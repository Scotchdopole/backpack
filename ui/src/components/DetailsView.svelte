<!--
  Settings and details: secondary information, separated by hairlines and
  space only. "Needs attention" appears only when it has something to say.
-->
<script lang="ts">
  import Icon from "./Icon.svelte";
  import Route from "./Route.svelte";
  import Toggle from "./Toggle.svelte";
  import type { Action } from "../lib/actions";
  import { issueText } from "../lib/copy";
  import { ago } from "../lib/format";
  import type { Details, StatusSnapshot } from "../lib/status";

  let {
    snapshot,
    details,
    now,
    act,
    setStartAtLogin,
  }: {
    snapshot: StatusSnapshot;
    details: Details;
    now: number;
    act: (action: Action) => void;
    setStartAtLogin: (value: boolean) => void;
  } = $props();
</script>

<div class="details">
  <section>
    <h2>Backup</h2>
    <Route localFolder={snapshot.localFolder} destination={snapshot.destination} />
    <div class="links">
      <button class="link" type="button" onclick={() => act("chooseFolder")}>Change folder</button>
      <button class="link" type="button" onclick={() => act("openInDrive")}>
        Open in Drive <Icon name="external" size={13} />
      </button>
    </div>
  </section>

  {#if details.issues.length > 0}
    <section>
      <h2>Needs attention</h2>
      <ul class="list">
        {#each details.issues as issue (issue.path)}
          <li>
            <span class="primary-line" title={issue.path}>{issue.path}</span>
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
  </section>
</div>

<style>
  .details {
    height: 100%;
    overflow-y: auto;
    padding: var(--s-4) var(--s-8) var(--s-8);
    scrollbar-gutter: stable;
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
