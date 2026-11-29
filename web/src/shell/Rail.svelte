<script lang="ts">
  import type { Attachment } from "svelte/attachments";
  import { agentLabel } from "../lib/agent-name";
  import { actionRegistry, HELP_GROUP } from "../lib/action-registry.svelte";
  import { Icon, type IconName } from "../lib/icons";
  import { hub } from "../lib/hub.svelte";
  import { overview } from "../lib/overview.svelte";
  import { roomsStore } from "../lib/rooms.svelte";
  import { router } from "../lib/router.svelte";
  import { runningCount } from "../lib/running-count";
  import {
    agentPlaceLocation,
    formatLocation,
    HOME,
    INBOX,
    locationAt,
    placesEqual,
    showsAgentPlace,
    type AppLocation,
    type Place,
  } from "../lib/routes";
  import {
    Badge,
    Button,
    IconButton,
    Kbd,
    Menu,
    MenuItem,
    MenuSeparator,
    StatusDot,
    VisuallyHidden,
  } from "../lib/ui";
  import type { RailAccordion } from "./accordion.svelte";
  import InstanceSwitcher from "./InstanceSwitcher.svelte";
  import { AGENT_PANEL_PLACES, agentRowStatus } from "./rail-model";
  import type { ShellActions } from "./shell-actions";

  // The rail: the search row, Home and Inbox, every agent with its places in
  // an accordion, the team's places (the user's pinned rooms hang under
  // Rooms), and a footer with help and Settings. When
  // the user has more than one instance, a switcher sits above the search row. At
  // phone width the same rail opens in the drawer.

  interface Props {
    accordion: RailAccordion;
    actions: ShellActions;
    /** Set in the phone drawer: shows a close button, and is called once a place opens. */
    onclose?: () => void;
  }

  let { accordion, actions, onclose }: Props = $props();

  const uid = $props.id();
  const ROOMS: Place = { kind: "rooms", room: null, tab: "active" };
  const WORKBENCH: Place = { kind: "workbench", artifact: null };
  const SHARED_FILES: Place = { kind: "shared-files" };
  const ROW_KEYS = new Set(["ArrowDown", "ArrowUp", "Home", "End"]);

  const place = $derived(router.place);
  const homeCount = $derived(overview.needsYou.count);
  /** Agent messages unread across every active room. */
  const roomsUnread = $derived(roomsStore.unreadTotal);
  const helpActions = $derived(actionRegistry.all.filter((action) => action.group === HELP_GROUP));

  /** The Inbox, Rooms, and the Workbench stay current whatever filter, room, or artifact they show. */
  function isCurrent(target: Place): boolean {
    if (target.kind === "inbox" || target.kind === "workbench" || target.kind === "rooms") {
      return place.kind === target.kind;
    }
    return placesEqual(place, target);
  }

  /** Go to `to` (push) and close the drawer. */
  function go(to: AppLocation): void {
    void router.open(to);
    onclose?.();
  }

  /** A row's link click: a modified click opens the place in a new tab, as a link does. */
  function follow(event: MouseEvent, to: AppLocation, onFollow?: () => void): void {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) {
      return;
    }
    event.preventDefault();
    onFollow?.();
    go(to);
  }

  /** Up and Down move between the rows that show, Home and End go to the ends. */
  const rowKeys: Attachment<HTMLElement> = (container) => {
    const onKeydown = (event: KeyboardEvent): void => {
      if (!ROW_KEYS.has(event.key) || !(event.target instanceof HTMLElement)) return;
      const rows = [...container.querySelectorAll<HTMLElement>("[data-rail-row]")].filter(
        (row) => row.closest("[hidden]") === null,
      );
      const at = rows.indexOf(event.target);
      if (at < 0) return;
      event.preventDefault();
      const targets: Record<string, number> = {
        Home: 0,
        End: rows.length - 1,
        ArrowDown: Math.min(at + 1, rows.length - 1),
        ArrowUp: Math.max(at - 1, 0),
      };
      rows[targets[event.key] ?? at]?.focus();
    };
    container.addEventListener("keydown", onKeydown);
    return () => container.removeEventListener("keydown", onKeydown);
  };
</script>

{#snippet rowLink(target: Place, label: string, icon: IconName, count = 0, countLabel = "")}
  <a
    class="rail-row"
    href={formatLocation(locationAt(target))}
    data-rail-row
    aria-current={isCurrent(target) ? "page" : undefined}
    onclick={(event) => follow(event, locationAt(target))}
  >
    <Icon name={icon} size={15} />
    <span class="rail-label">{label}</span>
    <Badge {count} label={countLabel} solid={target.kind === "inbox"} />
  </a>
{/snippet}

{#snippet placeRow(target: Place, label: string, icon: IconName, count = 0, countLabel = "")}
  <li>
    {@render rowLink(target, label, icon, count, countLabel)}
  </li>
{/snippet}

<nav class="shell-rail" aria-label="Places and agents">
  <div class="rail-top">
    <span class="rail-mark"><Icon name="mark" size={16} />Residuum</span>
    {#if onclose}
      <IconButton icon="close" label="Close menu" data-overlay-close onclick={onclose} />
    {/if}
  </div>

  <InstanceSwitcher />

  <button type="button" class="rail-search" aria-haspopup="dialog" onclick={actions.openSearch}>
    <Icon name="search" size={15} />
    <span class="rail-label">Search or jump to</span>
    <Kbd keys={["Mod", "K"]} />
  </button>

  <div class="rail-scroll" {@attach rowKeys}>
    <ul class="rail-list rail-home">
      {@render placeRow(
        HOME,
        "Home",
        "home",
        homeCount,
        homeCount === 1 ? "thing needs you" : "things need you",
      )}
      {@render placeRow(INBOX, "Inbox", "inbox", overview.inboxUnread, "unread")}
    </ul>

    <div class="rail-heading">
      <span id="{uid}-agents">Agents</span>
      <IconButton icon="plus" size="sm" label="Create an agent" onclick={actions.createAgent} />
    </div>
    <ul class="rail-list" aria-labelledby="{uid}-agents">
      {#each hub.agents as agent (agent.name)}
        {@const viewed = router.viewedAgent === agent.name}
        {@const status = agentRowStatus(agent, {
          activity: hub.activityOf(agent.name),
          stopping: hub.isStopping(agent.name),
          viewed,
          onItsChat: viewed && place.kind === "chat",
        })}
        {@const expanded = accordion.open === agent.name}
        {@const chat = agentPlaceLocation(agent.name, "chat", "page")}
        <li>
          <div class="rail-agent-head">
            <a
              class="rail-agent"
              href={formatLocation(chat)}
              data-rail-row
              data-rail-agent={agent.name}
              data-viewed={viewed || undefined}
              aria-current={place.kind === "chat" && place.agent === agent.name
                ? "page"
                : undefined}
              onclick={(event) => follow(event, chat, () => accordion.expand(agent.name))}
            >
              <StatusDot state={status.dot} working={status.working} />
              <span class="rail-label">{agentLabel(agent)}</span>
              <span class="rail-tail" aria-hidden="true">
                {#if status.tail.kind === "unread"}
                  <Badge count={status.tail.count} solid />
                {:else if status.tail.kind === "word"}
                  <span class="rail-word" data-tone={status.tail.tone}>{status.tail.word}</span>
                {/if}
              </span>
              <VisuallyHidden>, {status.spoken}</VisuallyHidden>
            </a>
            <button
              type="button"
              class="rail-chevron"
              aria-label="{agentLabel(agent)} places"
              aria-expanded={expanded}
              aria-controls="{uid}-places-{agent.name}"
              onclick={() => accordion.toggle(agent.name)}
            >
              <Icon name="chevron-down" size={14} />
            </button>
          </div>
          <ul class="rail-places" id="{uid}-places-{agent.name}" hidden={!expanded}>
            {#each AGENT_PANEL_PLACES as entry (entry.kind)}
              {@const running = entry.kind === "activity" ? runningCount(agent.name) : 0}
              {@const page = agentPlaceLocation(agent.name, entry.kind, "page")}
              {@const current = showsAgentPlace(router.location, agent.name, entry.kind)}
              <li class="rail-place-row" data-current={current || undefined}>
                <a
                  class="rail-place"
                  href={formatLocation(page)}
                  data-rail-row
                  aria-current={current ? "page" : undefined}
                  onclick={(event) => follow(event, page)}
                >
                  <Icon name={entry.icon} size={15} />
                  <span class="rail-label">{entry.label}</span>
                  <Badge count={running} label="running" />
                </a>
                <!-- In the phone drawer the panel is a full-screen sheet, so beside chat means nothing there. -->
                {#if !onclose}
                  <IconButton
                    class="rail-beside"
                    icon="panel"
                    size="sm"
                    label="Open {entry.label} beside chat"
                    onclick={() => go(agentPlaceLocation(agent.name, entry.kind, "beside-chat"))}
                  />
                {/if}
              </li>
            {/each}
          </ul>
        </li>
      {/each}
    </ul>

    <div class="rail-heading"><span id="{uid}-team">Team</span></div>
    <ul class="rail-list" aria-labelledby="{uid}-team">
      <li class="rail-rooms-item">
        {@render rowLink(ROOMS, "Rooms", "users", roomsUnread, "unread")}
        <!-- Pinned rooms stay in reach without opening Rooms; only active ones hang here. -->
        {#if roomsStore.pinnedRooms.length > 0}
          <ul class="rail-places rail-rooms" aria-label="Pinned rooms">
            {#each roomsStore.pinnedRooms as pinned (pinned.id)}
              {@const target = { kind: "rooms", room: pinned.id, tab: "active" } satisfies Place}
              {@const viewing = place.kind === "rooms" && place.room === pinned.id}
              {@const unread = viewing ? 0 : pinned.unread_count}
              <li>
                <a
                  class="rail-place"
                  href={formatLocation(locationAt(target))}
                  data-rail-row
                  data-room={pinned.id}
                  aria-current={viewing ? "page" : undefined}
                  onclick={(event) => follow(event, locationAt(target))}
                >
                  <span class="rail-label">{pinned.name}</span>
                  <Badge count={unread} label="unread" />
                </a>
              </li>
            {/each}
          </ul>
        {/if}
      </li>
      {@render placeRow(WORKBENCH, "Workbench", "grid")}
      {@render placeRow(SHARED_FILES, "Shared files", "folder")}
    </ul>
  </div>

  <div class="rail-foot">
    <Menu label="Help" side="top">
      {#snippet trigger(props)}
        <Button variant="quiet" size="sm" icon="help" {...props}>Help</Button>
      {/snippet}
      {#each helpActions as action (action.id)}
        {#if action.id === "help:feedback"}<MenuSeparator />{/if}
        <MenuItem label={action.label} onselect={() => void actionRegistry.run(action)} />
      {/each}
    </Menu>
    <IconButton icon="settings" label="Settings" onclick={actions.openSettings} />
  </div>
</nav>

<style>
  .shell-rail {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
    background: var(--color-stone-1);
  }

  .rail-top {
    display: flex;
    flex: none;
    align-items: center;
    justify-content: space-between;
    min-height: var(--layout-place-header-height);
    padding: var(--space-8) var(--space-10) var(--space-4) var(--space-18);
  }

  .rail-mark {
    display: flex;
    align-items: center;
    gap: var(--space-10);
    font-family: var(--font-mark);
    font-size: var(--font-size-sm);
    font-weight: var(--font-weight-medium);
    letter-spacing: 0.2em;
    text-transform: uppercase;
    color: var(--color-text);

    & :global(svg) {
      color: var(--color-vein);
    }
  }

  .rail-search {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--space-8);
    height: 34px;
    margin: 0 var(--space-10) var(--space-4);
    padding: 0 var(--space-8) 0 var(--space-10);
    border-radius: var(--corner-sm);
    background: var(--color-stone-2);
    color: var(--color-text-3);
    font-size: var(--font-size-sm);
    text-align: start;
    transition:
      background-color var(--duration-fast) var(--ease-out),
      color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-3);
      color: var(--color-text-2);
    }
  }

  .rail-scroll {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--space-4) var(--space-8) var(--space-16);
  }

  .rail-list {
    list-style: none;
  }

  .rail-home {
    margin-top: var(--space-4);
  }

  .rail-heading {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: var(--space-14) var(--space-2) var(--space-6) var(--space-8);
    font-size: var(--font-size-xs);
    font-weight: var(--font-weight-medium);
    color: var(--color-text-3);
  }

  .rail-row,
  .rail-agent,
  .rail-place {
    display: flex;
    align-items: center;
    width: 100%;
    border-radius: var(--corner-sm);
    color: var(--color-text-2);
    text-decoration: none;
    transition:
      background-color var(--duration-fast) var(--ease-out),
      color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-3);
      color: var(--color-text);
    }

    &[aria-current="page"] {
      background: var(--color-vein-tint);
      color: var(--color-text);
    }
  }

  .rail-agent-head {
    display: flex;
    align-items: center;
    border-radius: var(--corner-sm);
    transition: background-color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-3);
    }
  }

  .rail-agent {
    flex: 1;
    min-width: 0;
    gap: var(--space-10);
    height: 32px;
    padding: 0 var(--space-4) 0 var(--space-8);

    &:hover {
      background: none;
    }
  }

  .rail-row {
    gap: var(--space-10);
    height: 32px;
    padding: 0 var(--space-8);
  }

  .rail-agent[data-viewed] {
    color: var(--color-text);
    font-weight: var(--font-weight-medium);
  }

  .rail-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .rail-tail {
    display: contents;
  }

  .rail-word {
    font-size: var(--font-size-xs);
    font-weight: var(--font-weight-regular);
    color: var(--color-text-3);

    &[data-tone="danger"] {
      color: var(--color-err-text);
    }

    &[data-tone="accent"] {
      color: var(--color-vein-bright);
    }

    /* text-3 is not allowed on the current row's vein tint; text-2 is. */
    [aria-current="page"] &[data-tone="quiet"] {
      color: var(--color-text-2);
    }
  }

  .rail-chevron {
    display: grid;
    place-items: center;
    flex: none;
    width: 26px;
    height: 26px;
    margin-right: var(--space-4);
    border-radius: var(--corner-sm);
    color: var(--color-text-3);
    transition:
      background-color var(--duration-fast) var(--ease-out),
      color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-4);
      color: var(--color-text);
    }

    & :global(svg) {
      transform: rotate(-90deg);
      transition: transform var(--duration-base) var(--ease-out);
    }

    &[aria-expanded="true"] :global(svg) {
      transform: none;
    }
  }

  /* An agent's places hang from a thin vein that runs down from its row. */
  .rail-places {
    position: relative;
    padding: var(--space-2) 0 var(--space-8) calc(var(--space-24) + var(--space-2));
    list-style: none;

    &::before {
      content: "";
      position: absolute;
      top: 0;
      bottom: var(--space-14);
      left: 15.5px;
      width: 1px;
      background: linear-gradient(180deg, var(--color-vein-dim), var(--color-vein-tint));
    }
  }

  /* A place under an agent, and its way to open beside the agent's Chat. The row carries the hover and current fills, so they cover both. */
  .rail-place-row {
    display: flex;
    align-items: center;
    border-radius: var(--corner-sm);
    transition: background-color var(--duration-fast) var(--ease-out);

    &:hover {
      background: var(--color-stone-3);
    }

    &[data-current] {
      background: var(--color-vein-tint);
    }

    /* Beside chat stays out of the way until the row is in play, and shows on the row that is open. */
    & > :global(.rail-beside) {
      flex: none;
      margin-right: var(--space-2);
      opacity: 0;
    }

    &:hover > :global(.rail-beside),
    &:focus-within > :global(.rail-beside),
    &[data-current] > :global(.rail-beside) {
      opacity: 1;
    }
  }

  .rail-place {
    position: relative;
    flex: 1;
    min-width: 0;
    gap: 9px;
    height: 30px;
    padding: 0 var(--space-8);
    font-size: var(--font-size-sm);

    &:hover,
    &[aria-current="page"] {
      background: none;
    }

    &[aria-current="page"]::before {
      content: "";
      position: absolute;
      top: 50%;
      left: -10.5px;
      width: var(--space-8);
      height: 1px;
      background: var(--color-vein-bright);
      box-shadow: 0 0 6px var(--color-vein-line);
    }
  }

  /* Pinned rooms hang from the Rooms row on the same vein an agent's places use. */
  .rail-rooms {
    padding-bottom: var(--space-2);
    margin-bottom: var(--space-4);
  }

  .rail-foot {
    display: flex;
    flex: none;
    align-items: center;
    justify-content: space-between;
    padding: var(--space-10) var(--space-12) var(--space-14);
    border-top: 1px solid var(--color-line-soft);
  }

  /* Touch has no hover: beside chat shows on every row. */
  @media (hover: none) {
    .rail-place-row > :global(.rail-beside) {
      opacity: 1;
    }
  }

  @media (max-width: 760px) {
    .rail-search {
      height: var(--layout-touch-target);

      /* A phone has no keyboard to press it on. */
      & :global(.ui-kbd) {
        display: none;
      }
    }

    .rail-row,
    .rail-agent,
    .rail-place {
      height: var(--layout-touch-target);
    }

    .rail-chevron {
      width: var(--layout-touch-target);
      height: var(--layout-touch-target);
    }
  }
</style>
