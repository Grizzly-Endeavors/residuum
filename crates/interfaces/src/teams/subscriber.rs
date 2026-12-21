use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::outbound::ChatOutbound;
use residuum_bus::attachment::FileAttachment;

use super::TeamsRuntime;
use super::connector::{ConnectorError, image_activity, message_activity, typing_activity};
use super::image;
use super::store::{ConversationRef, base_conversation_id};

/// Per-message text budget. Teams rejects activities over ~28 KB; this
/// leaves room for the JSON envelope and multi-byte characters.
pub(super) const MAX_MESSAGE_BYTES: usize = 20_000;
const TYPING_INTERVAL: Duration = Duration::from_secs(3);

pub(super) async fn run_teams_subscriber(rt: Arc<TeamsRuntime>, subs: crate::BaseSubscribers) {
    crate::outbound::run(subs, rt).await;
}

#[async_trait]
impl ChatOutbound for Arc<TeamsRuntime> {
    type Target = ConversationRef;

    fn name(&self) -> &'static str {
        "teams"
    }

    fn delivers_intermediate(&self) -> bool {
        self.cfg.deliver_intermediate
    }

    fn display_name(&self) -> &'static str {
        "Microsoft Teams"
    }

    fn explain_failure(&self, reason: &str) -> Option<String> {
        explain_connector_failure(reason, &self.cfg.app_id)
    }

    fn unknown_conversation_reason(&self) -> &'static str {
        "the bot no longer knows that conversation"
    }

    fn publisher(&self) -> &residuum_bus::Publisher {
        &self.publisher
    }

    async fn reply_target(&self, correlation_id: &str) -> Option<ConversationRef> {
        self.target_for(correlation_id).await
    }

    fn release_reply(&self, correlation_id: &str) {
        self.reply_targets.release(correlation_id);
    }

    async fn conversation_target(&self, conversation_id: &str) -> Option<ConversationRef> {
        self.store
            .conversation(base_conversation_id(conversation_id))
            .await
            .map(|stored| stored.scoped_to(conversation_id))
    }

    async fn describe(&self, _conversation_id: &str, target: &ConversationRef) -> String {
        target.label.clone()
    }

    fn target_label(&self, target: &ConversationRef) -> String {
        target.label.clone()
    }

    fn start_typing(&self, target: ConversationRef) -> tokio::sync::watch::Sender<()> {
        let rt = Arc::clone(self);
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(());
        residuum_core::util::spawn_in_span(async move {
            loop {
                if let Err(e) = rt
                    .connector
                    .send_activity(&target, &typing_activity())
                    .await
                {
                    tracing::trace!(error = %e, "teams typing indicator failed");
                }
                tokio::select! {
                    () = tokio::time::sleep(TYPING_INTERVAL) => {}
                    _ = stop_rx.changed() => break,
                }
            }
        });
        stop_tx
    }

    async fn send(
        &self,
        target: &ConversationRef,
        content: &str,
        attachment: Option<&FileAttachment>,
    ) -> Result<(), String> {
        let Some(attachment) = attachment else {
            if content.is_empty() {
                return Ok(());
            }
            return self
                .try_send_text(target, content)
                .await
                .map_err(|e| e.to_string());
        };
        let text = match send_with_image(self, target, content, attachment).await {
            Ok(()) => return Ok(()),
            Err(ImageNotSent::Failed(e)) => return Err(e.to_string()),
            Err(ImageNotSent::NotShown { caption, reason }) => {
                tracing::warn!(
                    file = %attachment.path.display(),
                    reason = %reason,
                    "teams could not show the attachment; sending the text with a note"
                );
                attachment_fallback(&caption, attachment, &reason)
            }
        };
        self.try_send_text(target, &text)
            .await
            .map_err(|e| e.to_string())
    }
}

enum ImageNotSent {
    /// The picture can't go to Teams. `caption` is the part of the message
    /// that hasn't been sent yet, and `reason` finishes "I couldn't show it
    /// here: …".
    NotShown { caption: String, reason: String },
    /// Sending failed for a reason that has nothing to do with the picture.
    Failed(ConnectorError),
}

const MAX_SOURCE_IMAGE_BYTES: u64 = 50 * 1024 * 1024;

/// Post `attachment` inline as a picture, with `content` as its caption.
/// A caption too long for one message goes first as text, and its last part
/// rides with the picture.
async fn send_with_image(
    rt: &TeamsRuntime,
    target: &ConversationRef,
    content: &str,
    attachment: &FileAttachment,
) -> Result<(), ImageNotSent> {
    let not_shown = |reason: &str| ImageNotSent::NotShown {
        caption: content.to_string(),
        reason: reason.to_string(),
    };
    if !attachment.mime_type.starts_with("image/") {
        return Err(not_shown(
            "Teams only takes pictures from me, not other kinds of file",
        ));
    }
    let file_len = tokio::fs::metadata(&attachment.path)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, file = %attachment.path.display(), "failed to stat a teams attachment");
            not_shown("I couldn't read the file")
        })?
        .len();
    if file_len > MAX_SOURCE_IMAGE_BYTES {
        return Err(not_shown(
            "the image file is too large to process for Teams",
        ));
    }
    let bytes = tokio::fs::read(&attachment.path).await.map_err(|e| {
        tracing::warn!(error = %e, file = %attachment.path.display(), "failed to read a teams attachment");
        not_shown("I couldn't read the file")
    })?;
    let image = match residuum_core::util::spawn_blocking_in_span(move || image::fit(&bytes)).await
    {
        Ok(Ok(image)) => image,
        Ok(Err(e)) => return Err(not_shown(&e.to_string())),
        Err(e) => {
            tracing::warn!(error = %e, "preparing a teams picture did not finish");
            return Err(not_shown("I couldn't prepare the picture"));
        }
    };
    if let Some((from, to)) = image.resized {
        tracing::debug!(
            file = %attachment.path.display(),
            from = ?from,
            to = ?to,
            "scaled a picture down to fit teams' inline limit"
        );
    }

    let mut chunks = crate::chunking::chunk_text(content, MAX_MESSAGE_BYTES);
    let caption = chunks.pop().unwrap_or_default();
    for chunk in &chunks {
        rt.connector
            .send_activity(target, &message_activity(chunk))
            .await
            .map_err(ImageNotSent::Failed)?;
    }
    let activity = image_activity(
        &caption,
        &shown_name(&attachment.filename, image.media_type),
        image.media_type,
        &image.data_uri(),
    );
    match rt.connector.send_activity(target, &activity).await {
        Ok(()) => Ok(()),
        Err(ConnectorError::Status { status, .. })
            if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE =>
        {
            Err(ImageNotSent::NotShown {
                caption,
                reason: "Teams turned the message down as too large".to_string(),
            })
        }
        Err(e) => Err(ImageNotSent::Failed(e)),
    }
}

/// `filename` with the extension of the format the picture is sent in, which
/// differs from the file's own when it had to be re-encoded.
fn shown_name(filename: &str, media_type: &str) -> String {
    let path = std::path::Path::new(filename);
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let (matches, wanted) = if media_type == "image/jpeg" {
        (matches!(extension.as_deref(), Some("jpg" | "jpeg")), "jpg")
    } else {
        (extension.as_deref() == Some("png"), "png")
    };
    if matches {
        filename.to_string()
    } else {
        path.with_extension(wanted).to_string_lossy().into_owned()
    }
}

/// The text the owner sees when an attachment can't be shown in Teams: the
/// message, then a note naming the file, why it isn't here, and where it was
/// saved.
fn attachment_fallback(content: &str, attachment: &FileAttachment, reason: &str) -> String {
    format!(
        "{content}\n\n_I made a file for you ({}), but I couldn't show it here: {reason}. \
         It's saved at `{}` and available in the web UI._",
        attachment.filename,
        attachment.path.display()
    )
    .trim_start()
    .to_string()
}

/// The owner's fix for a send failure whose cause Microsoft names with a
/// known Entra error code. `app_id` is the bot's configured app (bot) ID.
fn explain_connector_failure(reason: &str, app_id: &str) -> Option<String> {
    // AADSTS7000229: the bot's app registration has no service principal in
    // the tenant, so Entra refuses it a Bot Connector token and every reply
    // fails.
    if reason.contains("AADSTS7000229") {
        return Some(format!(
            "Microsoft won't let the bot sign in because its app isn't set up in your \
             organization's Microsoft account directory. Someone with admin rights there can fix \
             it with this Azure CLI command, then send the bot a message to check: \
             az ad sp create --id {app_id}"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_ID: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn missing_service_principal_names_the_command_for_this_bot() {
        let reason = "could not get a bot token from Microsoft: 401 Unauthorized: \
                      {\"error\":\"invalid_client\",\"error_description\":\"AADSTS7000229: \
                      The client application 11111111-2222-3333-4444-555555555555 is missing \
                      service principal in the tenant.\"}";

        let fix = explain_connector_failure(reason, APP_ID).expect("a known cause has a fix");

        assert!(
            fix.contains(&format!("az ad sp create --id {APP_ID}")),
            "the fix should name the command for this bot: {fix}"
        );
        assert!(
            !fix.contains("AADSTS"),
            "the owner-facing fix should not repeat Microsoft's error code: {fix}"
        );
        assert!(
            !fix.contains('`'),
            "web UI errors render as plain text, so markdown would show literally: {fix}"
        );
    }

    fn attachment(path: &str, mime_type: &str) -> FileAttachment {
        let path = std::path::PathBuf::from(path);
        FileAttachment {
            filename: path
                .file_name()
                .expect("test path names a file")
                .to_string_lossy()
                .into_owned(),
            path,
            mime_type: mime_type.to_string(),
            size: 10,
        }
    }

    #[test]
    fn fallback_names_the_file_why_it_is_missing_and_where_it_is() {
        let file = attachment("/agent/report.pdf", "application/pdf");

        let text = attachment_fallback(
            "Here's the report.",
            &file,
            "Teams only takes pictures from me, not other kinds of file",
        );

        assert_eq!(
            text,
            "Here's the report.\n\n_I made a file for you (report.pdf), but I couldn't show it \
             here: Teams only takes pictures from me, not other kinds of file. It's saved at \
             `/agent/report.pdf` and available in the web UI._"
        );
    }

    #[test]
    fn fallback_without_a_message_starts_with_the_note() {
        let file = attachment("/agent/page.png", "image/png");

        let text = attachment_fallback("", &file, "Teams turned the message down as too large");

        assert!(text.starts_with("_I made a file"), "{text}");
    }

    #[test]
    fn a_picture_keeps_its_name_unless_it_was_re_encoded() {
        assert_eq!(shown_name("page.png", "image/png"), "page.png");
        assert_eq!(shown_name("photo.JPEG", "image/jpeg"), "photo.JPEG");
        assert_eq!(shown_name("page.png", "image/jpeg"), "page.jpg");
        assert_eq!(shown_name("anim.gif", "image/png"), "anim.png");
        assert_eq!(shown_name("screenshot", "image/png"), "screenshot.png");
    }

    #[test]
    fn unrecognized_failure_has_no_fix() {
        let reason = "bot connector returned 403 Forbidden: {\"error\":{\"code\":\"BotDisabled\"}}";

        assert_eq!(explain_connector_failure(reason, APP_ID), None);
    }
}
