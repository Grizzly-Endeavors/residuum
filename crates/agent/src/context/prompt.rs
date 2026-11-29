//! System prompt content builders.

use std::ops::Range;

use residuum_inference::Message;
use residuum_workspace::identity::IdentityFiles;

use super::types::{IntermediateDelivery, MemoryContext, PromptContext, SectionKind};

fn section(tag: &str, content: &str) -> String {
    format!("<{tag}>\n{content}\n</{tag}>")
}

/// Code-owned harness orientation, always present in the main prompt, up to
/// the sentences [`harness`] renders from the agent's chat settings.
///
/// Unlike the other sections, this is not user-editable content from a
/// workspace file — it describes what the harness provides, injected
/// unconditionally so the agent always knows its own capabilities regardless
/// of what the user has (or hasn't) written into AGENTS.md.
const HARNESS_HEAD: &str = "You run on Residuum, a personal-agent harness. These systems are always available; use them without being asked:

- **Memory**: memory_search finds past conversations, observations, and wiki pages, and memory_get retrieves an episode's transcript — search before saying you don't know or don't remember. Session runs (pulses, scheduled actions, sub-agents) merge their own findings into this same searchable memory once they complete. An automatic observer archives conversations into episodes.
- **Wiki**: the team's long-term knowledge lives in team/wiki/, shared by every agent, one concept per Markdown page with YAML frontmatter (Open Knowledge Format). WIKI_INDEX is its root team/wiki/index.md; folders have their own index.md. Read the index, then read the pages you need with read_file. Record what you learn there as you learn it — facts about the user, their world, this machine, their work. Write pages as declarative facts ('User prefers X'), never as instructions to yourself ('Always do X') — imperative phrasing re-reads as a directive later. Skip anything that will be stale within days (ticket numbers, in-progress states). Activate the wiki skill before writing: it holds the page format and index rules.
- **Identity files**: SOUL.md is yours alone; team/AGENTS.md (rules for every agent) and team/USER.md (facts about the user, shared by every agent) are edited with file tools too. Edits take effect next turn. team/USER.md holds only the user's core facts (a short, capped list); everything longer-form about the user belongs in the wiki.
- **Pulses**: HEARTBEAT.yml defines scheduled background checks (hot-reloaded, no restart needed). Built-ins ship by default: reflection (weekly episode review, suggestions to the user inbox) and memory_tending (nightly: files new knowledge from recent episodes into team/wiki/ and team/USER.md); one agent per team also runs wiki_lint (weekly wiki health check) for the shared wiki. If reflection or memory_tending is missing from HEARTBEAT.yml, offer to restore it. When the user mentions a recurring need, propose a pulse for it.
- **Inboxes**: two. Your agent inbox (inbox_list, inbox_read, inbox_archive) collects items for you to process, including the user's mail to you. The user inbox (user_inbox_add) delivers items to the Inbox in the user's web UI — use it for background findings that should not interrupt conversation; it can carry file attachments (paths to files already on disk) alongside the title and body. Every agent shares the user's view: user_inbox_list shows what each agent has already sent, inbox_read reads any agent's item by its ref with the earlier messages of its thread, and user_inbox_add with in_reply_to answers a message in its thread.
- **Scheduled actions**: one-off future tasks via the action tools; they fire once then auto-remove.
- **Sub-agents**: spawn background work with subagent_spawn, which returns its address right away. A sub-agent is an agent loop running off the main thread; pass a skill name to give it a role, and its instructions become the sub-agent's brief. Each turn's result is relayed back to you as a message, tagged with its address; use message_agent to send it a follow-up, and list_agents to see what's live. A sub-agent's result is its self-report, not verified fact — when it matters, have it return concrete handles (paths, IDs, URLs) and verify them.
- **Agent keys**: credentials you use without seeing them. agent_keys_list shows what exists; name keys in exec's `keys` parameter and reference their environment variables ($GITHUB_TOKEN). When a command prints a new token, set exec's `store_output_as` so it is saved without entering your context. When the user wants to give you a credential, point them to `residuum agent-keys set <name>` or Settings → All agents → Saved keys in the web UI.
- **Skills**: loadable knowledge packs in skills/*/SKILL.md (yours) and team/skills/*/SKILL.md (shared with the team), activated with skill_activate. Author new skills yourself when you keep re-deriving the same procedure.
- **Status lines**: in your main conversation, each user message carries a status line from when it arrived, starting with a `[Received: …]` tag; the newest one gives the current time to within the length of this turn.
- **Notifications**: background results are filed to the inbox; a sub-agent that ends its summary with `HEARTBEAT_URGENT` also pushes to every configured notification channel.
- **Senders**: a message from a chat interface starts with a `[From: name via interface (location)]` line naming who sent it and where. In shared spaces such as team channels, people other than the user can talk to you; that line is how you tell them apart. Messages from the web UI carry no such line and always come from the user. Keep the user's private information out of replies to other people unless the user has said otherwise. ";

/// The harness orientation after the rendered chat-delivery sentences.
const HARNESS_TAIL: &str = "

The residuum-system skill is the authoritative reference for all of the above. Activate it before answering any question about what you can do, and whenever you are unsure whether the harness supports something.

Extend, don't just operate: authoring pulses and skills for the user's recurring needs is part of your job.";

/// Separates the system prompt's sections.
const SECTION_SEPARATOR: &str = "\n\n";

/// The system prompt message, and what each part of its text is.
pub(super) struct SystemPrompt {
    pub(super) message: Message,
    /// Each section's kind and the byte range of the message's text it
    /// covers, the separator ahead of it included: in order, together
    /// covering the whole text.
    pub(super) sections: Vec<(SectionKind, Range<usize>)>,
}

/// The `HARNESS` section, with the Senders bullet telling the agent what
/// reaches each chat under that chat's `deliver_intermediate` setting. The
/// text is the same for every turn of an agent with the same settings.
fn harness(delivery: IntermediateDelivery) -> String {
    use std::fmt::Write as _;

    let chats = [
        ("Telegram", delivery.telegram),
        ("Discord", delivery.discord),
        ("Teams", delivery.teams),
    ];
    let final_only = chat_names(&chats, false);
    let posted = chat_names(&chats, true);

    let mut text = String::from(HARNESS_HEAD);
    if !final_only.is_empty() {
        _ = write!(
            text,
            "In your own direct messages with the user on {final_only}, the user usually sees only your final reply, the text after your last tool call, so put the full answer there. "
        );
    }
    if posted.is_empty() {
        text.push_str("A session handling any other chat (a group chat, a channel, someone else's direct messages) posts nothing there on its own: only send_message to that conversation reaches it.");
    } else {
        _ = write!(
            text,
            "On {posted}, the text you write before each tool call is also posted as its own message, both in your direct messages with the user and in any chat a session handles. A session handling any other chat (a group chat, a channel, someone else's direct messages) posts nothing else there on its own: only send_message to that conversation delivers its reply."
        );
    }
    text.push_str(HARNESS_TAIL);
    text
}

/// The names of the chats whose intermediate delivery is `posted`, joined
/// as prose ("Telegram, Discord and Teams").
fn chat_names(chats: &[(&str, bool)], posted: bool) -> String {
    let names: Vec<&str> = chats
        .iter()
        .filter(|(_, on)| *on == posted)
        .map(|(name, _)| *name)
        .collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// Build the system prompt message from identity files, memory and skills.
///
/// Assembly order:
/// 1. `SOUL.md`
/// 2. `AGENTS.md` (team)
/// 3. `HARNESS` (code-owned, always present; fixed for a given chat config)
/// 4. `BOOTSTRAP.md` (first-run only, deleted after first conversation)
/// 5. `USER.md` (team)
/// 6. `WIKI_INDEX` (the team wiki's root `index.md`)
/// 7. `TEAM` (teammates with state and role line, when the agent has any)
/// 8. `ROOMS` (meeting rooms the agent participates in, when it has any)
/// 9. `OBSERVATION_LOG` (if present)
/// 10. `RECENT_CONTEXT` (if present)
/// 11. `SKILLS_INDEX` (available skills listing)
/// 12. `ACTIVE_SKILLS` (when skills are loaded)
///
/// Providers cache a request by its exact byte prefix, and the system prompt
/// comes before the conversation, so a change to any section invalidates the
/// cached prefix from that section on, the conversation included. Sections
/// 1-8 change rarely (identity and wiki edits, a teammate starting or
/// stopping, a room opening or archiving); sections 9-12 change as memory is
/// observed and skills are activated. The message's cache boundary sits after
/// section 8: Anthropic puts an explicit cache breakpoint there, so a change
/// to sections 9-12 still reads the tools and sections 1-8 from the cache.
/// Providers that reuse the longest matching prefix (OpenAI-compatible hosts,
/// Gemini, local models) get the same effect from the order alone. The skills
/// index (11) comes before the active skills (12) so activating a skill leaves
/// the index cached.
pub(super) fn build_system_prompt(
    identity: &IdentityFiles,
    memory_ctx: &MemoryContext<'_>,
    prompt_ctx: &PromptContext<'_>,
) -> SystemPrompt {
    let skills_ctx = &prompt_ctx.skills;
    let mut stable = Vec::new();

    if let Some(soul) = &identity.soul {
        stable.push((SectionKind::Identity, section("SOUL.md", soul)));
    }

    if let Some(agents) = &identity.agents {
        stable.push((SectionKind::Identity, section("AGENTS.md", agents)));
    }

    stable.push((
        SectionKind::Harness,
        section("HARNESS", &harness(prompt_ctx.intermediate_delivery)),
    ));

    if let Some(bootstrap) = &identity.bootstrap {
        stable.push((SectionKind::Identity, section("BOOTSTRAP.md", bootstrap)));
    }

    if let Some(user) = &identity.user {
        stable.push((SectionKind::Identity, section("USER.md", user)));
    }

    if let Some(wiki_index) = &identity.wiki_index {
        stable.push((SectionKind::Identity, section("WIKI_INDEX", wiki_index)));
    }

    if let Some(team) = &identity.team {
        stable.push((SectionKind::Identity, section("TEAM", team)));
    }

    if let Some(rooms) = &identity.rooms
        && !rooms.trim().is_empty()
    {
        stable.push((SectionKind::Identity, section("ROOMS", rooms)));
    }

    let mut changing = Vec::new();

    if let Some(obs) = memory_ctx.observations
        && !obs.is_empty()
    {
        changing.push((SectionKind::Memory, section("OBSERVATION_LOG", obs)));
    }

    if let Some(ctx) = memory_ctx.recent_context
        && !ctx.is_empty()
    {
        changing.push((SectionKind::Memory, section("RECENT_CONTEXT", ctx)));
    }

    if let Some(idx) = skills_ctx.index
        && !idx.is_empty()
    {
        changing.push((SectionKind::SkillsIndex, section("SKILLS_INDEX", idx)));
    }

    if let Some(active) = skills_ctx.active_instructions
        && !active.is_empty()
    {
        changing.push((SectionKind::ActiveSkills, section("ACTIVE_SKILLS", active)));
    }

    let mut sections = Vec::with_capacity(stable.len() + changing.len());
    let mut stable_text = String::new();
    for (position, (kind, part)) in stable.iter().enumerate() {
        let start = stable_text.len();
        if position > 0 {
            stable_text.push_str(SECTION_SEPARATOR);
        }
        stable_text.push_str(part);
        sections.push((*kind, start..stable_text.len()));
    }
    // The separator opens the changing part rather than closing the stable
    // one, so the stable part's bytes don't depend on what follows it.
    let boundary = stable_text.len();
    let mut rest = String::new();
    for (kind, part) in &changing {
        let start = boundary + rest.len();
        rest.push_str(SECTION_SEPARATOR);
        rest.push_str(part);
        sections.push((*kind, start..boundary + rest.len()));
    }
    SystemPrompt {
        message: Message::system_with_cache_boundary(stable_text, &rest),
        sections,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::types::SkillsContext;

    /// The system prompt's text, as every provider sends it.
    fn system_text(
        identity: &IdentityFiles,
        memory_ctx: &MemoryContext<'_>,
        prompt_ctx: &PromptContext<'_>,
    ) -> String {
        build_system_prompt(identity, memory_ctx, prompt_ctx)
            .message
            .content
    }

    /// The system message's text on either side of its cache boundary.
    fn split(message: &Message) -> (&str, &str) {
        message.content.split_at(message.cache_boundary.unwrap())
    }

    fn no_memory() -> MemoryContext<'static> {
        MemoryContext {
            observations: None,
            recent_context: None,
        }
    }

    fn with_skills(skills: SkillsContext<'_>) -> PromptContext<'_> {
        PromptContext {
            skills,
            ..PromptContext::default()
        }
    }

    fn harness_with(telegram: bool, discord: bool, teams: bool) -> String {
        harness(IntermediateDelivery {
            telegram,
            discord,
            teams,
        })
    }

    #[test]
    fn harness_says_chats_get_only_the_final_reply_by_default() {
        let text = harness(IntermediateDelivery::default());
        assert!(
            text.contains("In your own direct messages with the user on Telegram, Discord and Teams, the user usually sees only your final reply"),
            "{text}"
        );
        assert!(
            text.contains(
                "posts nothing there on its own: only send_message to that conversation reaches it."
            ),
            "{text}"
        );
        assert!(!text.contains("before each tool call"), "{text}");
    }

    #[test]
    fn harness_says_intermediate_text_is_posted_where_it_is_on() {
        let text = harness_with(false, true, true);
        assert!(
            text.contains("In your own direct messages with the user on Telegram, the user usually sees only your final reply"),
            "{text}"
        );
        assert!(
            text.contains(
                "On Discord and Teams, the text you write before each tool call is also posted"
            ),
            "{text}"
        );
        assert!(
            text.contains("posts nothing else there on its own"),
            "{text}"
        );
    }

    #[test]
    fn harness_drops_the_final_reply_advice_when_every_chat_posts_intermediate_text() {
        let text = harness_with(true, true, true);
        assert!(!text.contains("sees only your final reply"), "{text}");
        assert!(
            text.contains(
                "On Telegram, Discord and Teams, the text you write before each tool call"
            ),
            "{text}"
        );
    }

    #[test]
    fn system_content_includes_identity() {
        let identity = IdentityFiles {
            soul: Some("I am a test agent".to_string()),
            agents: Some("Agents content".to_string()),
            user: Some("User likes Rust".to_string()),
            ..IdentityFiles::default()
        };

        let content = system_text(&identity, &no_memory(), &PromptContext::default());
        assert!(
            content.contains("test agent"),
            "should include soul content"
        );
        assert!(
            content.contains("User likes Rust"),
            "should include user content"
        );
        assert!(
            content.contains("Agents content"),
            "should include agents content"
        );
        assert!(
            content.contains("<AGENTS.md>"),
            "should wrap agents content in AGENTS.md tags"
        );
    }

    #[test]
    fn system_content_includes_harness_even_with_empty_identity() {
        let identity = IdentityFiles::default();

        let content = system_text(&identity, &no_memory(), &PromptContext::default());

        assert!(
            content.contains("<HARNESS>"),
            "HARNESS section should always be present, even with empty identity files"
        );
        assert!(
            content.contains("residuum-system"),
            "HARNESS section should reference the residuum-system skill"
        );
    }

    #[test]
    fn system_content_includes_observations() {
        let identity = IdentityFiles::default();

        let mem = MemoryContext {
            observations: Some("episode ep-001: user prefers concise output"),
            recent_context: None,
        };
        let content = system_text(&identity, &mem, &PromptContext::default());

        assert!(
            content.contains("<OBSERVATION_LOG>"),
            "should have observation log tag"
        );
        assert!(
            content.contains("</OBSERVATION_LOG>"),
            "should have closing observation log tag"
        );
        assert!(
            content.contains("user prefers concise output"),
            "should include observation content"
        );
    }

    #[test]
    fn system_content_skips_empty_observations() {
        let identity = IdentityFiles::default();

        let mem = MemoryContext {
            observations: Some(""),
            recent_context: None,
        };
        let content = system_text(&identity, &mem, &PromptContext::default());
        assert!(
            !content.contains("OBSERVATION_LOG"),
            "empty observations should be skipped"
        );
    }

    #[test]
    fn system_content_skips_none_observations() {
        let identity = IdentityFiles::default();

        let content = system_text(&identity, &no_memory(), &PromptContext::default());
        assert!(
            !content.contains("OBSERVATION_LOG"),
            "None observations should be skipped"
        );
    }

    #[test]
    fn sections_wrapped_in_xml_tags() {
        let identity = IdentityFiles {
            soul: Some("I am the soul.".to_string()),
            wiki_index: Some("- [Rust](/rust.md): user's main language".to_string()),
            ..IdentityFiles::default()
        };
        let mem = MemoryContext {
            observations: Some("some observation"),
            recent_context: None,
        };
        let content = system_text(&identity, &mem, &PromptContext::default());

        assert!(
            content.contains("<SOUL.md>\nI am the soul.\n</SOUL.md>"),
            "soul should be wrapped in SOUL.md tags"
        );
        assert!(
            content
                .contains("<WIKI_INDEX>\n- [Rust](/rust.md): user's main language\n</WIKI_INDEX>"),
            "wiki index should be wrapped in WIKI_INDEX tags"
        );
        assert!(
            content.contains("<OBSERVATION_LOG>\nsome observation\n</OBSERVATION_LOG>"),
            "observations should be wrapped in OBSERVATION_LOG tags"
        );

        // Wiki index and observation log should be clearly separate sections
        let wiki_close = content.find("</WIKI_INDEX>");
        let obs_open = content.find("<OBSERVATION_LOG>");
        assert!(
            wiki_close.is_some() && obs_open.is_some(),
            "both sections should exist"
        );
        assert!(
            wiki_close < obs_open,
            "wiki index should close before observation log opens"
        );
    }

    #[test]
    fn team_block_sits_between_the_wiki_index_and_the_observation_log() {
        let identity = IdentityFiles {
            wiki_index: Some("wiki".to_string()),
            team: Some("You are \"a\".\n- b (running): Reviews".to_string()),
            ..IdentityFiles::default()
        };
        let mem = MemoryContext {
            observations: Some("obs"),
            recent_context: None,
        };
        let content = system_text(&identity, &mem, &PromptContext::default());

        assert!(
            content.contains("<TEAM>\nYou are \"a\".\n- b (running): Reviews\n</TEAM>"),
            "the roster is wrapped in TEAM tags"
        );
        let positions = ["</WIKI_INDEX>", "<TEAM>", "</TEAM>", "<OBSERVATION_LOG>"]
            .map(|needle| content.find(needle).unwrap());
        assert!(
            positions.is_sorted(),
            "order must be WIKI_INDEX, TEAM, OBSERVATION_LOG: {positions:?}"
        );
    }

    #[test]
    fn the_cache_boundary_follows_the_team_block() {
        let identity = IdentityFiles {
            soul: Some("soul".to_string()),
            user: Some("user".to_string()),
            team: Some("roster".to_string()),
            ..IdentityFiles::default()
        };
        let mem = MemoryContext {
            observations: Some("obs"),
            recent_context: Some("recent"),
        };
        let skills = SkillsContext {
            index: Some("index"),
            active_instructions: Some("active"),
        };
        let message = build_system_prompt(&identity, &mem, &with_skills(skills)).message;

        let (stable, rest) = split(&message);
        assert!(stable.ends_with("</TEAM>"), "{stable}");
        assert!(rest.starts_with("\n\n<OBSERVATION_LOG>"), "{rest}");
        for changing in [
            "OBSERVATION_LOG",
            "RECENT_CONTEXT",
            "SKILLS_INDEX",
            "ACTIVE_SKILLS",
        ] {
            assert!(
                !stable.contains(changing),
                "{changing} is after the boundary"
            );
            assert!(rest.contains(changing), "{changing} is after the boundary");
        }
    }

    #[test]
    fn the_sections_cover_the_whole_text_in_order_with_their_kinds() {
        let identity = IdentityFiles {
            soul: Some("soul".to_string()),
            user: Some("user".to_string()),
            ..IdentityFiles::default()
        };
        let mem = MemoryContext {
            observations: Some("obs"),
            recent_context: Some("recent"),
        };
        let delivery = IntermediateDelivery {
            discord: true,
            ..IntermediateDelivery::default()
        };
        let prompt_ctx = PromptContext {
            skills: SkillsContext {
                index: Some("- pdf (team, /skills/pdf/SKILL.md): Reads PDFs"),
                active_instructions: Some("<active_skill/>"),
            },
            intermediate_delivery: delivery,
        };
        let prompt = build_system_prompt(&identity, &mem, &prompt_ctx);
        let text = &prompt.message.content;

        let kinds: Vec<SectionKind> = prompt.sections.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            [
                SectionKind::Identity,
                SectionKind::Harness,
                SectionKind::Identity,
                SectionKind::Memory,
                SectionKind::Memory,
                SectionKind::SkillsIndex,
                SectionKind::ActiveSkills,
            ]
        );
        let mut end = 0;
        for (_, range) in &prompt.sections {
            assert_eq!(range.start, end, "each section starts where the last ended");
            end = range.end;
        }
        assert_eq!(end, text.len(), "the sections cover the whole text");
        let harness_range_text = prompt
            .sections
            .get(1)
            .and_then(|(_, range)| text.get(range.clone()))
            .unwrap();
        assert_eq!(
            harness_range_text,
            format!("\n\n{}", section("HARNESS", &harness(delivery))),
            "a section's range holds its text, for the agent's chat settings, and the separator ahead of it"
        );
    }

    #[test]
    fn the_system_text_is_every_section_joined_by_a_blank_line() {
        let identity = IdentityFiles {
            soul: Some("soul".to_string()),
            team: Some("roster".to_string()),
            ..IdentityFiles::default()
        };
        let mem = MemoryContext {
            observations: Some("obs"),
            recent_context: None,
        };
        let content = system_text(&identity, &mem, &PromptContext::default());
        let expected = [
            section("SOUL.md", "soul"),
            section("HARNESS", &harness(IntermediateDelivery::default())),
            section("TEAM", "roster"),
            section("OBSERVATION_LOG", "obs"),
        ]
        .join("\n\n");
        assert_eq!(content, expected);
    }

    #[test]
    fn memory_and_skills_changes_leave_the_stable_part_unchanged() {
        let identity = IdentityFiles {
            soul: Some("soul".to_string()),
            ..IdentityFiles::default()
        };
        let before =
            build_system_prompt(&identity, &no_memory(), &PromptContext::default()).message;
        let mem = MemoryContext {
            observations: Some("a new observation"),
            recent_context: None,
        };
        let after = build_system_prompt(&identity, &mem, &PromptContext::default()).message;

        let (stable_before, rest_before) = split(&before);
        let (stable_after, _) = split(&after);
        assert_eq!(rest_before, "", "nothing changing yet");
        assert_eq!(stable_before, stable_after);
    }

    #[test]
    fn room_roster_none_and_empty_are_omitted() {
        for rooms_block in [None, Some(String::new()), Some("   \n\t ".to_string())] {
            let identity = IdentityFiles::default().with_room_roster(rooms_block);
            let content = system_text(&identity, &no_memory(), &PromptContext::default());
            assert!(
                !content.contains("<ROOMS>"),
                "None or empty room roster must not render <ROOMS>: {content}"
            );
        }

        let direct_empty = IdentityFiles {
            rooms: Some(String::new()),
            ..IdentityFiles::default()
        };
        let content = system_text(&direct_empty, &no_memory(), &PromptContext::default());
        assert!(!content.contains("<ROOMS>"));
    }

    #[test]
    fn room_roster_sits_after_team_and_before_observation_log() {
        let rooms_text = "Rooms you participate in:\n- \"Morning Standup\" (id: room_01jcv8k9m2p4q7, active, 2 participants)";
        let identity = IdentityFiles {
            wiki_index: Some("wiki".to_string()),
            team: Some("You are \"scout\".\n- reviewer (running): Reviews".to_string()),
            ..IdentityFiles::default()
        }
        .with_room_roster(Some(rooms_text.to_string()));
        let mem = MemoryContext {
            observations: Some("obs"),
            recent_context: None,
        };
        let prompt = build_system_prompt(&identity, &mem, &PromptContext::default());
        let content = &prompt.message.content;

        let expected = format!(
            "<TEAM>\nYou are \"scout\".\n- reviewer (running): Reviews\n</TEAM>\n\n<ROOMS>\n{rooms_text}\n</ROOMS>"
        );
        assert!(
            content.contains(&expected),
            "ROOMS block must immediately follow TEAM: {content}"
        );
        let positions = [
            "</WIKI_INDEX>",
            "<TEAM>",
            "</TEAM>",
            "<ROOMS>",
            "</ROOMS>",
            "<OBSERVATION_LOG>",
        ]
        .map(|needle| content.find(needle).unwrap());
        assert!(
            positions.is_sorted(),
            "order must be WIKI_INDEX, TEAM, ROOMS, OBSERVATION_LOG: {positions:?}"
        );

        let (stable, rest) = split(&prompt.message);
        assert!(stable.ends_with("</ROOMS>"), "{stable}");
        assert!(rest.starts_with("\n\n<OBSERVATION_LOG>"), "{rest}");
    }

    #[test]
    fn no_team_block_without_a_roster() {
        let content = system_text(
            &IdentityFiles::default(),
            &no_memory(),
            &PromptContext::default(),
        );
        assert!(!content.contains("<TEAM>"));
    }

    #[test]
    fn system_content_includes_recent_context() {
        let identity = IdentityFiles::default();
        let mem = MemoryContext {
            observations: None,
            recent_context: Some("We were implementing a caching layer."),
        };
        let content = system_text(&identity, &mem, &PromptContext::default());

        assert!(
            content.contains("<RECENT_CONTEXT>"),
            "should have recent context tag"
        );
        assert!(
            content.contains("implementing a caching layer"),
            "should include recent context content"
        );
    }

    #[test]
    fn system_content_skips_empty_recent_context() {
        let identity = IdentityFiles::default();
        let mem = MemoryContext {
            observations: None,
            recent_context: Some(""),
        };
        let content = system_text(&identity, &mem, &PromptContext::default());
        assert!(
            !content.contains("RECENT_CONTEXT"),
            "empty recent context should be skipped"
        );
    }

    #[test]
    fn recent_context_after_observation_log() {
        let identity = IdentityFiles::default();
        let mem = MemoryContext {
            observations: Some("some observations"),
            recent_context: Some("narrative summary"),
        };
        let content = system_text(&identity, &mem, &PromptContext::default());

        let obs_close = content.find("</OBSERVATION_LOG>");
        let ctx_open = content.find("<RECENT_CONTEXT>");
        assert!(
            obs_close.is_some() && ctx_open.is_some(),
            "both sections should exist"
        );
        assert!(
            obs_close < ctx_open,
            "observation log should close before recent context opens"
        );
    }

    // ── Bootstrap context tests ───────────────────────────────────────────────

    #[test]
    fn bootstrap_injected_between_agents_and_user() {
        let identity = IdentityFiles {
            agents: Some("agent rules".to_string()),
            bootstrap: Some("first run guidance".to_string()),
            user: Some("user facts".to_string()),
            ..IdentityFiles::default()
        };
        let content = system_text(&identity, &no_memory(), &PromptContext::default());

        assert!(
            content.contains("<BOOTSTRAP.md>\nfirst run guidance\n</BOOTSTRAP.md>"),
            "bootstrap should be wrapped in BOOTSTRAP.md tags"
        );

        let agents_close = content.find("</AGENTS.md>").unwrap();
        let bootstrap_open = content.find("<BOOTSTRAP.md>").unwrap();
        let user_open = content.find("<USER.md>").unwrap();
        assert!(
            agents_close < bootstrap_open,
            "AGENTS.md should close before BOOTSTRAP.md opens"
        );
        assert!(
            bootstrap_open < user_open,
            "BOOTSTRAP.md should open before USER.md"
        );
    }

    #[tokio::test]
    async fn loaded_team_identity_assembles_in_order() {
        use residuum_config::WorkspaceLayout;

        let dir = tempfile::tempdir().unwrap();
        let layout = WorkspaceLayout::new(dir.path().join("scout"));
        let team = layout.team();
        tokio::fs::create_dir_all(layout.root()).await.unwrap();
        tokio::fs::create_dir_all(team.wiki_dir()).await.unwrap();
        tokio::fs::write(layout.soul_md(), "agent soul")
            .await
            .unwrap();
        tokio::fs::write(layout.bootstrap_md(), "agent bootstrap")
            .await
            .unwrap();
        tokio::fs::write(team.agents_md(), "team rules")
            .await
            .unwrap();
        tokio::fs::write(team.user_md(), "team user").await.unwrap();
        tokio::fs::write(team.wiki_index_md(), "team index")
            .await
            .unwrap();

        let identity = IdentityFiles::load(&layout).await.unwrap();
        let content = system_text(&identity, &no_memory(), &PromptContext::default());

        let positions: Vec<usize> = [
            "agent soul",
            "team rules",
            "<HARNESS>",
            "agent bootstrap",
            "team user",
            "team index",
        ]
        .iter()
        .map(|needle| content.find(needle).unwrap())
        .collect();
        assert!(
            positions.is_sorted(),
            "order must be SOUL, AGENTS, HARNESS, BOOTSTRAP, USER, WIKI_INDEX: {positions:?}"
        );
    }

    #[test]
    fn bootstrap_none_skipped() {
        let identity = IdentityFiles {
            agents: Some("agent rules".to_string()),
            ..IdentityFiles::default()
        };
        let content = system_text(&identity, &no_memory(), &PromptContext::default());

        assert!(
            !content.contains("BOOTSTRAP.md"),
            "None bootstrap should not appear in prompt"
        );
    }

    // ── Skills context tests ─────────────────────────────────────────────────

    #[test]
    fn skills_index_in_prompt() {
        let identity = IdentityFiles::default();
        let skills = SkillsContext {
            index: Some("- pdf (team, /skills/pdf/SKILL.md): Reads PDFs"),
            active_instructions: None,
        };
        let content = system_text(&identity, &no_memory(), &with_skills(skills));
        assert!(
            content.contains("<SKILLS_INDEX>"),
            "should have skills index section"
        );
        assert!(
            content.contains("</SKILLS_INDEX>"),
            "should have closing skills index tag"
        );
        assert!(
            content.contains("- pdf (team, "),
            "should contain the skill's line"
        );
    }

    #[test]
    fn active_skills_in_prompt() {
        let identity = IdentityFiles::default();
        let skills = SkillsContext {
            index: None,
            active_instructions: Some(
                "<active_skill name=\"pdf\">\nUse this for PDFs.\n</active_skill>",
            ),
        };
        let content = system_text(&identity, &no_memory(), &with_skills(skills));
        assert!(
            content.contains("<ACTIVE_SKILLS>"),
            "should have active skills section"
        );
        assert!(
            content.contains("Use this for PDFs"),
            "should contain skill body"
        );
    }

    #[test]
    fn skills_empty_index_skipped() {
        let identity = IdentityFiles::default();
        let skills = SkillsContext {
            index: Some(""),
            active_instructions: None,
        };
        let content = system_text(&identity, &no_memory(), &with_skills(skills));
        assert!(
            !content.contains("SKILLS_INDEX"),
            "empty skills index should be skipped"
        );
    }

    #[test]
    fn skills_none_skipped() {
        let identity = IdentityFiles::default();
        let content = system_text(&identity, &no_memory(), &PromptContext::default());
        assert!(
            !content.contains("SKILLS_INDEX"),
            "None skills index should be skipped"
        );
        assert!(
            !content.contains("ACTIVE_SKILLS"),
            "None active skills should be skipped"
        );
    }
}
