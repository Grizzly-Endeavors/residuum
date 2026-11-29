<script lang="ts">
  import { untrack } from "svelte";
  import type { RoomRosterCandidate } from "../../lib/hub-types";
  import { roomsStore } from "../../lib/rooms.svelte";
  import {
    Badge,
    Banner,
    Button,
    Dialog,
    Spinner,
    StatusDot,
    TextField,
    Toggle,
  } from "../../lib/ui";
  import { leafSlugOf, seatBadge } from "./seat-labels";

  interface Props {
    open: boolean;
    candidates: readonly RoomRosterCandidate[];
    /** True while the candidates are being fetched; a remote peer can hold that for seconds. */
    loading?: boolean;
    oncreated?: (roomId: string) => void;
  }

  let { open = $bindable(false), candidates, loading = false, oncreated }: Props = $props();

  const uid = $props.id();

  let name = $state("");
  let topic = $state("");
  let selectedSeatIds = $state<string[]>([]);
  /** Off: seats speak only when @mentioned (the default). On: agents pick who answers. */
  let autoRouting = $state(false);
  /** On: the new room is listed in the rail under Rooms from the start. */
  let pinned = $state(false);
  let formError = $state<string | null>(null);
  let submitting = $state(false);

  $effect(() => {
    if (!open) return;
    untrack(() => {
      name = "";
      topic = "";
      selectedSeatIds = [];
      autoRouting = false;
      pinned = false;
      formError = null;
      submitting = false;
      void roomsStore.refreshCandidates().then(() => {
        if (open && roomsStore.error !== null) {
          formError ??= roomsStore.error;
          roomsStore.error = null;
        }
      });
    });
  });

  function toggleSeat(seatId: string): void {
    if (selectedSeatIds.includes(seatId)) {
      selectedSeatIds = selectedSeatIds.filter((id) => id !== seatId);
    } else {
      selectedSeatIds = [...selectedSeatIds, seatId];
    }
    if (formError !== null) formError = null;
  }

  /** `EXT A2A`, the sibling hub, or null for a local agent, which wears no badge. */
  function candidateBadge(candidate: RoomRosterCandidate): ReturnType<typeof seatBadge> {
    return seatBadge(candidate.kind, candidate.instance);
  }

  /** The list is empty only once it has loaded; until then it's still on its way. */
  const loadingCandidates = $derived(loading && candidates.length === 0);

  async function submit(): Promise<void> {
    const trimmed = name.trim();
    if (trimmed === "") {
      formError = "Room name is required.";
      return;
    }
    if (trimmed.length > 120) {
      formError = "Room name must be 120 characters or fewer.";
      return;
    }
    if (selectedSeatIds.length === 0) {
      formError = "Select at least 1 agent.";
      return;
    }
    submitting = true;
    formError = null;
    const response = await roomsStore.createRoom({
      name: trimmed,
      topic: topic.trim() === "" ? null : topic.trim(),
      seat_ids: selectedSeatIds,
      routing_mode: autoRouting ? "auto" : "mentions_only",
      pinned,
    });
    submitting = false;
    if (response === null) {
      formError = roomsStore.error ?? "Couldn't create the meeting room.";
      roomsStore.error = null;
      return;
    }
    open = false;
    oncreated?.(response.room.id);
  }

  function onsubmit(event: SubmitEvent): void {
    event.preventDefault();
    void submit();
  }

  function close(): void {
    if (submitting) return;
    open = false;
  }
</script>

<Dialog
  bind:open
  title="New room"
  description="Create a meeting room with several of your agents, connected hubs, or outside partners at once."
  size="md"
  fullscreenOnPhone
  onclose={close}
>
  <form id="{uid}-form" class="new-room-form" {onsubmit}>
    {#if formError !== null}
      <Banner tone="error" ondismiss={() => (formError = null)}>{formError}</Banner>
    {/if}

    <TextField
      label="Room name"
      bind:value={name}
      maxlength={120}
      placeholder="e.g., Architecture Sync"
      data-autofocus
      required
    />

    <TextField
      label="Topic (optional)"
      bind:value={topic}
      multiline
      rows={2}
      placeholder="Agenda or focus for this room"
    />

    <fieldset class="new-room-roster">
      <legend class="new-room-legend">Participants</legend>
      <p class="new-room-hint">Select at least 1 agent.</p>
      {#if loadingCandidates}
        <p class="new-room-empty new-room-loading" role="status">
          <Spinner size={14} />
          Loading participants…
        </p>
      {:else if candidates.length === 0}
        <p class="new-room-empty">
          No agents available. Start a local agent or connect an A2A agent and try again.
        </p>
      {:else}
        <ul class="new-room-candidates">
          {#each candidates as candidate (candidate.seat_id)}
            {@const checked = selectedSeatIds.includes(candidate.seat_id)}
            {@const handle = leafSlugOf(candidate.seat_id)}
            {@const badge = candidateBadge(candidate)}
            <li>
              <label class="candidate-row" data-checked={checked || undefined}>
                <input
                  type="checkbox"
                  {checked}
                  disabled={submitting || !candidate.online}
                  onchange={() => toggleSeat(candidate.seat_id)}
                />
                <StatusDot state={candidate.online ? "running" : "stopped"} />
                <span class="candidate-main">
                  <span class="candidate-head">
                    <span class="candidate-name">{candidate.display_name}</span>
                    {#if handle !== "" && candidate.display_name.toLowerCase() !== handle.toLowerCase()}
                      <span class="candidate-handle">@{handle}</span>
                    {/if}
                    {#if badge !== null}
                      <Badge tone={badge.tone}>{badge.label}</Badge>
                    {/if}
                    {#if !candidate.online}
                      <Badge tone="neutral">offline</Badge>
                    {/if}
                  </span>
                  {#if candidate.role !== null && candidate.role.trim() !== ""}
                    <span class="candidate-role">{candidate.role}</span>
                  {/if}
                </span>
              </label>
            </li>
          {/each}
        </ul>
      {/if}
    </fieldset>

    <Toggle
      label="Auto replies"
      hint="On: after you post, the agents decide among themselves who answers. Off (default): an agent answers only when you @mention it or @everyone."
      bind:checked={autoRouting}
    />

    <Toggle
      label="Pin to sidebar"
      hint="On: the room is listed in the left rail under Rooms, one click away."
      bind:checked={pinned}
    />
  </form>

  {#snippet actions()}
    <Button variant="quiet" disabled={submitting} onclick={close}>Cancel</Button>
    <Button type="submit" form="{uid}-form" variant="primary" loading={submitting}>
      Create room
    </Button>
  {/snippet}
</Dialog>

<style>
  .new-room-form {
    display: flex;
    flex-direction: column;
    gap: var(--space-14);
  }

  .new-room-roster {
    display: flex;
    flex-direction: column;
    gap: var(--space-6);
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }

  .new-room-legend {
    padding: 0;
    color: var(--color-text);
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-medium);
  }

  .new-room-hint,
  .new-room-empty {
    color: var(--color-text-3);
    font-size: var(--font-size-xs);
    --leading: var(--line-height-ui);
  }

  .new-room-candidates {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    max-height: 220px;
    padding: var(--space-4);
    overflow-y: auto;
    border: 1px solid var(--color-line);
    border-radius: var(--corner-md);
    background: var(--color-stone-2);
    list-style: none;
  }

  .new-room-loading {
    display: flex;
    align-items: center;
    gap: var(--space-8);
  }

  .candidate-row {
    display: flex;
    align-items: flex-start;
    gap: var(--space-10);
    padding: var(--space-8) var(--space-10);
    border-radius: var(--corner-sm);
    cursor: pointer;
    transition: background-color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-3);
    }

    &[data-checked] {
      background: var(--color-vein-tint);
    }

    & input[type="checkbox"] {
      flex: none;
      margin-top: var(--space-2);
      accent-color: var(--color-vein);
    }
  }

  .candidate-main {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .candidate-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-6);
  }

  .candidate-name {
    color: var(--color-text);
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-medium);
  }

  .candidate-handle {
    color: var(--color-text-3);
    font-family: var(--font-code);
    font-size: var(--font-size-xs);
  }

  .candidate-role {
    color: var(--color-text-2);
    font-size: var(--font-size-xs);
    --leading: var(--line-height-ui);
  }
</style>
