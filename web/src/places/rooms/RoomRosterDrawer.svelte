<script lang="ts">
  import { untrack } from "svelte";
  import type {
    RoomDetail,
    RoomRoutingMode,
    RoomRosterCandidate,
    RoomSeat,
    RoomSeatKind,
  } from "../../lib/hub-types";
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
  import { leafSlugOf, seatBadge, siblingInstanceOf } from "./seat-labels";

  interface Props {
    open: boolean;
    room: RoomDetail;
    candidates: readonly RoomRosterCandidate[];
    /** True while the candidates are being fetched; a remote peer can hold that for seconds. */
    loading?: boolean;
  }

  let { open = $bindable(false), room, candidates, loading = false }: Props = $props();

  let busySeatId = $state<string | null>(null);
  let actionError = $state<string | null>(null);
  let saving = $state(false);

  // Name and topic are a form: Save applies them. The routing switch applies at once.
  let name = $state("");
  let topic = $state("");

  // The form loads from the saved room only when the drawer opens or switches
  // room. Live updates to `room` while it's open must not clobber unsaved edits,
  // so this tracks the room's id (by value), not the `room` object.
  const roomId = $derived(room.id);

  $effect(() => {
    if (!open) return;
    void roomId;
    untrack(() => {
      const current = room;
      name = current.name;
      topic = current.topic ?? "";
      busySeatId = null;
      saving = false;
      actionError = null;
      void roomsStore.refreshCandidates().then(() => {
        if (open && roomsStore.error !== null) {
          actionError ??= roomsStore.error;
          roomsStore.error = null;
        }
      });
    });
  });

  const archived = $derived(room.status === "archived");
  const lastSeat = $derived(room.roster.length <= 1);
  const rosterIds = $derived(new Set(room.roster.map((seat) => seat.seat_id)));
  const availableCandidates = $derived(
    candidates.filter((candidate) => !rosterIds.has(candidate.seat_id)),
  );
  /** An empty list means "none to add" only once the candidates have loaded. */
  const loadingCandidates = $derived(loading && availableCandidates.length === 0);

  /** A seated or addable seat's badge: `EXT A2A`, its sibling hub, or none for a local agent. */
  function badgeOf(kind: RoomSeatKind, instance: string | null | undefined, seatId: string) {
    return seatBadge(kind, instance ?? siblingInstanceOf(seatId));
  }

  async function setRouting(mode: RoomRoutingMode): Promise<void> {
    if (archived || mode === room.routing_mode || saving) return;
    saving = true;
    actionError = null;
    const updated = await roomsStore.patchRoom(room.id, { routing_mode: mode });
    saving = false;
    if (updated === null) {
      actionError = roomsStore.error ?? "Couldn't change how replies are routed.";
      roomsStore.error = null;
    }
  }

  async function saveDetails(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (archived || saving) return;
    const trimmedName = name.trim();
    if (trimmedName === "") {
      actionError = "Room name is required.";
      return;
    }
    // The hub treats an empty topic as "no topic".
    const trimmedTopic = topic.trim();
    saving = true;
    actionError = null;
    const updated = await roomsStore.patchRoom(room.id, {
      name: trimmedName,
      topic: trimmedTopic,
    });
    saving = false;
    if (updated === null) {
      actionError = roomsStore.error ?? "Couldn't update the room.";
      roomsStore.error = null;
    }
  }
  async function addSeat(candidate: RoomRosterCandidate): Promise<void> {
    if (archived || !candidate.online || busySeatId !== null) return;
    busySeatId = candidate.seat_id;
    actionError = null;
    const updated = await roomsStore.patchRoom(room.id, { add_seats: [candidate.seat_id] });
    busySeatId = null;
    if (updated === null) {
      actionError = roomsStore.error ?? `Couldn't add ${candidate.display_name}.`;
      roomsStore.error = null;
    }
  }

  async function removeSeat(seat: RoomSeat): Promise<void> {
    if (archived || lastSeat || busySeatId !== null) return;
    busySeatId = seat.seat_id;
    actionError = null;
    const updated = await roomsStore.patchRoom(room.id, { remove_seats: [seat.seat_id] });
    busySeatId = null;
    if (updated === null) {
      actionError = roomsStore.error ?? `Couldn't remove ${seat.display_name}.`;
      roomsStore.error = null;
    }
  }
</script>

<Dialog
  bind:open
  title="Room roster"
  description="Rename the room, change its topic, and manage who is in {room.name}: local agents, sibling hubs, or outside partners."
  size="md"
  fullscreenOnPhone
  onclose={() => {
    open = false;
  }}
>
  <div class="roster-drawer">
    {#if actionError !== null}
      <Banner tone="error" ondismiss={() => (actionError = null)}>{actionError}</Banner>
    {/if}

    {#if archived}
      <Banner tone="info">This room is archived. Reopen it to edit it.</Banner>
    {/if}

    <form
      class="roster-section roster-form"
      aria-label="Room details"
      onsubmit={(event) => void saveDetails(event)}
    >
      <h3 class="roster-heading">Room details</h3>
      <TextField
        label="Room name"
        bind:value={name}
        maxlength={120}
        disabled={archived || saving}
      />
      <TextField
        label="Topic (optional)"
        bind:value={topic}
        multiline
        rows={2}
        disabled={archived || saving}
      />
      <Toggle
        label="Auto replies"
        hint="On: agents decide among themselves who answers each message. Off: an agent answers only when you @mention it or @everyone."
        checked={room.routing_mode === "auto"}
        disabled={archived}
        loading={saving}
        onchange={(checked) => void setRouting(checked ? "auto" : "mentions_only")}
      />
      <div class="roster-save">
        <Button type="submit" variant="secondary" loading={saving} disabled={archived || saving}>
          Save
        </Button>
      </div>
    </form>

    <section class="roster-section" aria-label="Active roster">
      <h3 class="roster-heading">Active roster ({room.roster.length})</h3>
      {#if lastSeat}
        <p class="roster-note">At least 1 active participant is required.</p>
      {/if}
      <ul class="roster-list">
        {#each room.roster as seat (seat.seat_id)}
          {@const used = room.window.per_seat_used[seat.seat_id] ?? 0}
          {@const handle = leafSlugOf(seat.seat_id)}
          {@const badge = badgeOf(seat.kind, seat.instance, seat.seat_id)}
          <li class="roster-item">
            <div class="roster-info">
              <div class="roster-title-row">
                <span class="roster-name">{seat.display_name}</span>
                {#if handle !== "" && seat.display_name.toLowerCase() !== handle.toLowerCase()}
                  <span class="roster-handle">@{handle}</span>
                {/if}
                {#if badge !== null}
                  <Badge tone={badge.tone}>{badge.label}</Badge>
                {/if}
                {#if used > 0}
                  <span class="roster-turns">{used}/3 turns</span>
                {/if}
              </div>
              {#if seat.role !== null && seat.role.trim() !== ""}
                <p class="roster-role">{seat.role}</p>
              {/if}
            </div>
            <Button
              size="sm"
              variant="quiet"
              aria-label="Remove {seat.display_name}"
              title={lastSeat ? "At least 1 active participant is required" : undefined}
              disabled={archived ||
                lastSeat ||
                (busySeatId !== null && busySeatId !== seat.seat_id)}
              loading={busySeatId === seat.seat_id}
              onclick={() => void removeSeat(seat)}
            >
              Remove
            </Button>
          </li>
        {/each}
      </ul>
    </section>

    <section class="roster-section" aria-label="Add participants">
      <h3 class="roster-heading">Add participants</h3>
      {#if loadingCandidates}
        <p class="roster-empty roster-loading" role="status">
          <Spinner size={14} />
          Loading participants…
        </p>
      {:else if availableCandidates.length === 0}
        <p class="roster-empty">All eligible agents are already on this roster.</p>
      {:else}
        <ul class="roster-list">
          {#each availableCandidates as candidate (candidate.seat_id)}
            {@const handle = leafSlugOf(candidate.seat_id)}
            {@const badge = badgeOf(candidate.kind, candidate.instance, candidate.seat_id)}
            <li class="roster-item">
              <StatusDot state={candidate.online ? "running" : "stopped"} />
              <div class="roster-info">
                <div class="roster-title-row">
                  <span class="roster-name">{candidate.display_name}</span>
                  {#if handle !== "" && candidate.display_name.toLowerCase() !== handle.toLowerCase()}
                    <span class="roster-handle">@{handle}</span>
                  {/if}
                  {#if badge !== null}
                    <Badge tone={badge.tone}>{badge.label}</Badge>
                  {/if}
                  {#if !candidate.online}
                    <Badge tone="neutral">offline</Badge>
                  {/if}
                </div>
                {#if candidate.role !== null && candidate.role.trim() !== ""}
                  <p class="roster-role">{candidate.role}</p>
                {/if}
              </div>
              <Button
                size="sm"
                variant="secondary"
                icon="plus"
                aria-label="Add {candidate.display_name}"
                title={!candidate.online ? "Agent is currently offline" : undefined}
                disabled={archived ||
                  !candidate.online ||
                  (busySeatId !== null && busySeatId !== candidate.seat_id)}
                loading={busySeatId === candidate.seat_id}
                onclick={() => void addSeat(candidate)}
              >
                Add
              </Button>
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  </div>

  {#snippet actions()}
    <Button variant="secondary" onclick={() => (open = false)}>Done</Button>
  {/snippet}
</Dialog>

<style>
  .roster-drawer {
    display: flex;
    flex-direction: column;
    gap: var(--space-18);
  }

  .roster-section {
    display: flex;
    flex-direction: column;
    gap: var(--space-8);
  }

  .roster-heading {
    color: var(--color-text);
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-semibold);
    --leading: var(--line-height-tight);
  }

  .roster-note,
  .roster-empty {
    color: var(--color-text-3);
    font-size: var(--font-size-xs);
    --leading: var(--line-height-ui);
  }

  .roster-loading {
    display: flex;
    align-items: center;
    gap: var(--space-8);
  }

  .roster-form {
    gap: var(--space-10);
  }

  .roster-save {
    display: flex;
    justify-content: flex-end;
  }

  .roster-list {
    display: flex;
    flex-direction: column;
    gap: var(--space-6);
    list-style: none;
  }

  .roster-item {
    display: flex;
    align-items: center;
    gap: var(--space-10);
    padding: var(--space-8) var(--space-10);
    border: 1px solid var(--color-line-soft);
    border-radius: var(--corner-md);
    background: var(--color-stone-2);
  }

  .roster-info {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: var(--space-2);
    min-width: 0;
  }

  .roster-title-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-6);
  }

  .roster-name {
    color: var(--color-text);
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-medium);
  }

  .roster-handle {
    color: var(--color-text-3);
    font-family: var(--font-code);
    font-size: var(--font-size-xs);
  }

  .roster-turns {
    color: var(--color-text-3);
    font-size: var(--font-size-xs);
    font-variant-numeric: tabular-nums;
  }

  .roster-role {
    color: var(--color-text-2);
    font-size: var(--font-size-xs);
    --leading: var(--line-height-ui);
  }
</style>
