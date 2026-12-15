<!--
  Settings, in two tabs: Backup (what is backed up, problems, recent files)
  and App (how Backpack itself behaves). Hairlines and space only.
  "Needs attention" appears only when it has something to say.
-->
<script lang="ts">
  import FolderMenu from "./FolderMenu.svelte";
  import Icon from "./Icon.svelte";
  import Route from "./Route.svelte";
  import Toggle from "./Toggle.svelte";
  import type { Action, FolderAction } from "../lib/actions";
  import { folderLine, issueText } from "../lib/copy";
  import { ago } from "../lib/format";
  import type { Details, FolderStatus, StatusSnapshot } from "../lib/status";

  let {
    snapshot,
    details,
    now,
    tab = $bindable("backup"),
    act,
    folderAct,
    onStop,
    setStartAtLogin,
  }: {
    snapshot: StatusSnapshot;
    details: Details;
    now: number;
    tab?: "backup" | "app";
    act: (action: Action) => void;
    folderAct: (id: number, action: FolderAction) => void;
    onStop: (folder: FolderStatus) => void;
    setStartAtLogin: (value: boolean) => void;
  } = $props();

  const several = $derived(snapshot.folders.length > 1);
  const only = $derived(snapshot.folders.length === 1 ? snapshot.folders[0] : null);
  let menuFor = $state<number | null>(null);
</script>

<div class="details">
  <div class="tabs" role="tablist" aria-label="Settings">
    <button class="tab" role="tab" type="button" aria-selected={tab === "backup"} onclick={() => (tab = "backup")}>Backup</button>
    <button class="tab" role="tab" type="button" aria-selected={tab === "app"} onclick={() => (tab = "app")}>App</button>
  </div>

  {#if tab === "backup"}
    <section>
      {#if several}
        <h2>Folders</h2>
        <ul class="list">
          {#each snapshot.folders as folder (folder.id)}
            {@const line = folderLine(folder)}
            <li
              class="folder"
              oncontextmenu={(event) => {
                event.preventDefault();
                menuFor = folder.id;
              }}
            >
              <span class="primary-line" title={folder.localFolder}>{folder.localFolder}</span>
              <span class="secondary-line" class:attention={line.tone === "attention"}>
                {line.tone === "attention" && line.note ? `${line.note} · ` : ""}{folder.destination ?? "Setting up"}
              </span>
              <span class="menu-slot">
                <FolderMenu
                  {folder}
                  bind:open={() => menuFor === folder.id, (open) => (menuFor = open ? folder.id : null)}
                  {folderAct}
                  {onStop}
                />
              </span>
            </li>
          {/each}
        </ul>
        <div class="links">
          <button class="link" type="button" onclick={() => act("addFolder")}>Add folder</button>
        </div>
      {:else}
        <h2>Backup</h2>
        <Route localFolder={snapshot.localFolder} destination={snapshot.destination} />
        <div class="links">
          <button class="link" type="button" onclick={() => act("chooseFolder")}>Change folder</button>
          {#if only}
            <button class="link" type="button" onclick={() => folderAct(only.id, "openInDrive")}>
              Open in Drive <Icon name="external" size={13} />
            </button>
          {/if}
          <button class="link" type="button" onclick={() => act("addFolder")}>Add folder</button>
        </div>
      {/if}
    </section>

    {#if details.issues.length > 0}
      <section>
        <h2>Needs attention</h2>
        <ul class="list">
          {#each details.issues as issue (issue.folder + issue.path)}
            <li>
              <span class="primary-line" title={issue.path}>{issue.path}</span>
              {#if several}
                <span class="time">{issue.folder}</span>
              {/if}
              <span class="secondary-line attention">{issueText(issue.reason)}</span>
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    <section>
      <h2>Recent</h2>
      {#if details.recent.length === 0}
        <p class="empty">Files appear here as they’re backed up.</p>
      {:else}
        <ul class="list">
          {#each details.recent as item (item.folder + item.name + item.at)}
            <li class="recent">
              <span class="primary-line" title={item.name}>{item.name}</span>
              <span class="time">{ago(item.at, now)}</span>
              <span class="secondary-line" title={item.folder}>{item.folder}</span>
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  {:else}
    <section>
      <h2>General</h2>
      <div class="rule">
        <Toggle checked={details.startAtLogin} label="Start Backpack when you sign in" onchange={setStartAtLogin} />
      </div>
    </section>

    <section>
      <h2>Google account</h2>
      <div class="rule split">
        <span class="value">{details.account ?? "Not connected"}</span>
        {#if details.account}
          <button class="link" type="button" onclick={() => act("disconnect")}>Disconnect</button>
        {/if}
      </div>
    </section>

    <section>
      <h2>About</h2>
      <div class="rule split">
        <span class="value">Backpack {details.version}</span>
        <button class="link" type="button" onclick={() => act("openLogs")}>Open logs folder</button>
      </div>
      <div class="links">
        <button class="link" type="button" onclick={() => act("openPrivacy")}>
          Privacy policy <Icon name="external" size={13} />
        </button>
        <button class="link" type="button" onclick={() => act("openSource")}>
          Source code <Icon name="external" size={13} />
        </button>
      </div>
    </section>
  {/if}
</div>

<style>
  .details {
    height: 100%;
    overflow-y: auto;
    padding: var(--s-4) var(--s-8) var(--s-8);
    scrollbar-gutter: stable;
  }

  /* Two tabs: plain words, the chosen one underlined in ink. */
  .tabs {
    display: flex;
    gap: var(--s-6);
    margin-bottom: var(--s-6);
    border-bottom: 1px solid var(--line);
  }
  .tab {
    margin-bottom: -1px;
    padding: var(--s-2) 0 var(--s-3);
    border-bottom: 1.5px solid transparent;
    color: var(--muted);
    transition:
      color var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease);
  }
  .tab[aria-selected="true"] {
    color: var(--ink);
    border-bottom-color: var(--ink);
  }
  @media (hover: hover) {
    .tab:hover {
      color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  section + section {
    margin-top: var(--s-8);
  }

  h2 {
    margin-bottom: var(--s-2);
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    font-weight: var(--w-medium);
    color: var(--muted);
  }

  .links {
    display: flex;
    gap: var(--s-6);
    margin-top: var(--s-3);
  }

  .link {
    display: inline-flex;
    align-items: center;
    gap: var(--s-1);
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--ink);
    text-decoration: underline;
    text-decoration-color: var(--line-strong);
    text-underline-offset: 3px;
    transition: text-decoration-color var(--m-out) var(--ease);
  }
  @media (hover: hover) {
    .link:hover {
      text-decoration-color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  .list {
    border-top: 1px solid var(--line);
  }
  .list li {
    display: grid;
    grid-template-columns: 1fr auto;
    column-gap: var(--s-4);
    padding: var(--s-2) 0;
    border-bottom: 1px solid var(--line);
  }

  .primary-line,
  .secondary-line {
    grid-column: 1;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .secondary-line {
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--muted);
  }
  .secondary-line.attention {
    color: var(--attention);
  }

  .folder .menu-slot {
    grid-column: 2;
    grid-row: 1 / span 2;
    align-self: center;
  }

  .time {
    grid-column: 2;
    grid-row: 1;
    font-size: var(--t-meta);
    color: var(--muted);
  }

  .empty {
    padding: var(--s-3) 0;
    border-top: 1px solid var(--line);
    color: var(--muted);
  }

  .rule {
    border-top: 1px solid var(--line);
    border-bottom: 1px solid var(--line);
  }
  .split {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-4);
    min-height: 44px;
  }
  .value {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
</style>
