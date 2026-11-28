<script lang="ts">
  // Meeting Rooms. Stage 3A lays the data layer (rooms store, routes, hub
  // frames); Stage 3B builds the list, transcript, composer, and roster here.
  import { roomsStore } from "../../lib/rooms.svelte";

  let { room = null, tab = "active" }: { room?: string | null; tab?: "active" | "archived" } =
    $props();

  $effect(() => {
    if (roomsStore.viewingRoomId !== room) roomsStore.setViewingRoom(room ?? null);
  });
</script>

<section class="place rooms" aria-labelledby="rooms-title">
  <h1 id="rooms-title">Rooms</h1>
  {#if room !== null}
    <p>{roomsStore.currentRoom?.name ?? "Opening room…"}</p>
  {:else if tab === "archived"}
    <p>{roomsStore.archivedRooms.length} archived.</p>
  {:else}
    <p>{roomsStore.activeRooms.length} active.</p>
  {/if}
</section>

<style>
  .rooms {
    padding: var(--space-4, 16px);
  }
</style>
