<!--
  The main window: one status, an optional progress line, where the backup
  goes (or, with several folders, one row each), and at most two actions.
  Everything else lives in Settings.
-->
<script lang="ts">
  import Button from "./Button.svelte";
  import FolderMenu from "./FolderMenu.svelte";
  import GoogleButton from "./GoogleButton.svelte";
  import Route from "./Route.svelte";
  import type { Action, FolderAction } from "../lib/actions";
  import { describe, folderLine } from "../lib/copy";
  import { bytes, count } from "../lib/format";
  import type { FolderStatus, StatusSnapshot } from "../lib/status";

  let {
    snapshot,
    now,
    notice,
    act,
    folderAct,
    stopping,
    onStop,
  }: {
    snapshot: StatusSnapshot;
    now: number;
    notice: string | null;
    act: (action: Action) => void;
    folderAct: (id: number, action: FolderAction) => void;
    /** The folder whose "Stop backing up" waits for a yes. */
    stopping: FolderStatus | null;
    /** Asks about stopping a folder; `null` cancels. */
    onStop: (folder: FolderStatus | null) => void;
  } = $props();
  /** The row whose menu is open. */
  let menuFor = $state<number | null>(null);

  const copy = $derived(describe(snapshot, now));
  const current = $derived(snapshot.state);
  /** Setup, sign-in and the destination question are about one folder. */
  const flow = $derived(current.kind === "setup" || current.kind === "connecting" || current.kind === "confirmDestination");
  const several = $derived(snapshot.folders.length > 1 && !flow);
  /** The folder a problem is about: the named one, or the only one. */
  const target = $derived(
    snapshot.folders.find((folder) => folder.name === snapshot.subject) ??
      (snapshot.folders.length === 1 ? snapshot.folders[0] : undefined),
  );

  function confirmStop() {
    if (stopping) folderAct(stopping.id, "stop");
    onStop(null);
  }
  const step = $derived(
    current.kind === "setup" ? ["chooseFolder", "connectDrive", "startAtLogin"].indexOf(current.step) + 1 : null,
  );
  const progress = $derived(snapshot.progress);
  const fraction = $derived(
    progress && progress.bytesTotal > 0 ? Math.min(progress.bytesDone / progress.bytesTotal, 1) : 0,
  );
</script>

{#if stopping}
<section class="main">
  <div class="status">
    <h2 class="title"><span>Stop backing up {stopping.name}?</span></h2>
    <p class="detail">
      New changes in {stopping.localFolder} won’t be backed up. The copy in {stopping.destination ?? "Drive"} stays in your
      Drive.
    </p>
  </div>
  <div class="foot">
    <div class="actions">
      <Button variant="primary" onclick={confirmStop}>Stop backing up</Button>
      <Button onclick={() => onStop(null)}>Cancel</Button>
    </div>
  </div>
</section>
{:else}
<section class="main">
  <div class="status" aria-live="polite">
    {#if step !== null}
      <p class="step">Step {step} of 3</p>
    {/if}
    <h2 class="title">
      {#if step === null}
        <span class="dot {copy.tone}" aria-hidden="true"></span>
      {/if}
      <span>{copy.title}</span>
    </h2>
    {#if copy.detail}
      <p class="detail">{copy.detail}</p>
    {/if}
    {#if notice}
      <p class="notice" role="alert">{notice}</p>
    {/if}

    {#if progress}
      <div class="progress">
        <div
          class="track"
          role="progressbar"
          aria-label="Backup progress"
          aria-valuemin="0"
          aria-valuemax="100"
          aria-valuenow={Math.round(fraction * 100)}
        >
          <div class="fill" style:transform="scaleX({fraction})"></div>
        </div>
        <p class="meta">
          {count(progress.filesDone)} of {count(progress.filesTotal)} files
          <span class="sep" aria-hidden="true">·</span>
          {bytes(progress.bytesDone)} of {bytes(progress.bytesTotal)}
        </p>
      </div>
    {/if}
  </div>

  <div class="foot">
    {#if several}
      <div class="folders">
        <ul class="list" aria-label="Folders">
          {#each snapshot.folders as folder (folder.id)}
            {@const line = folderLine(folder)}
            <li
              class="row"
              class:active={menuFor === folder.id}
              oncontextmenu={(event) => {
                event.preventDefault();
                menuFor = folder.id;
              }}
            >
              <span class="dot small {line.tone}" aria-hidden="true"></span>
              <span class="path" title={folder.localFolder}>{folder.localFolder}</span>
              {#if line.note}
                <span class="note" class:attention={line.tone === "attention"}>{line.note}</span>
              {/if}
              <span class="menu-slot">
                <FolderMenu
                  {folder}
                  up
                  bind:open={() => menuFor === folder.id, (open) => (menuFor = open ? folder.id : null)}
                  {folderAct}
                  {onStop}
                />
              </span>
            </li>
          {/each}
        </ul>
        <button class="link" type="button" onclick={() => act("addFolder")}>Add folder</button>
      </div>
    {:else if snapshot.localFolder || snapshot.destination}
      <div class="folders">
        <Route localFolder={snapshot.localFolder} destination={snapshot.destination} />
        {#if !flow}
          <button class="link" type="button" onclick={() => act("addFolder")}>Add folder</button>
        {/if}
      </div>
    {/if}

    <div class="actions">
      {#if current.kind === "setup" && current.step === "chooseFolder"}
        <Button variant="primary" onclick={() => act("chooseFolder")}>Choose folder</Button>
      {:else if current.kind === "setup" && current.step === "connectDrive"}
        <GoogleButton onclick={() => act("connectGoogle")} />
      {:else if current.kind === "setup" && current.step === "startAtLogin"}
        <Button variant="primary" onclick={() => act("enableStartAtLogin")}>Start at sign-in</Button>
        <Button onclick={() => act("skipStartAtLogin")}>Not now</Button>
      {:else if current.kind === "connecting"}
        <Button onclick={() => act("cancelConnect")}>Cancel</Button>
      {:else if current.kind === "confirmDestination"}
        <Button variant="primary" onclick={() => act("continueExistingBackup")}>Continue this backup</Button>
        <Button onclick={() => act("startNewBackup")}>Start a new one</Button>
      {:else if current.kind === "paused"}
        <Button variant="primary" onclick={() => act("resume")}>Resume backup</Button>
      {:else if current.kind === "needsAttention"}
        {#if current.reason.kind === "signInAgain"}
          <GoogleButton onclick={() => act("connectGoogle")} />
        {:else if current.reason.kind === "driveFull"}
          <Button onclick={() => act("openDriveStorage")}>Open Drive storage</Button>
        {:else if current.reason.kind === "destinationTrashed" && target}
          <Button variant="primary" onclick={() => folderAct(target.id, "startNew")}>Start a new backup folder</Button>
          <Button onclick={() => act("openDriveTrash")}>Open trash</Button>
        {:else if current.reason.kind === "destinationMissing" && target}
          <Button variant="primary" onclick={() => folderAct(target.id, "startNew")}>Start a new backup folder</Button>
        {:else}
          <Button onclick={() => act("showDetails")}>Show files</Button>
        {/if}
      {:else if current.kind !== "folderNotFound" || several}
        <Button onclick={() => act("pause")}>Pause backup</Button>
      {/if}
    </div>
  </div>
</section>
{/if}

<style>
  .main {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    height: 100%;
    padding: var(--s-8) var(--s-8) var(--s-8);
  }

  .step {
    margin-bottom: var(--s-3);
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--muted);
  }

  .title {
    display: flex;
    align-items: baseline;
    gap: var(--s-3);
    font-size: var(--t-status);
    line-height: var(--lh-status);
    font-weight: var(--w-medium);
    letter-spacing: -0.018em;
    text-wrap: balance;
  }

  /* The state dot. Filled = settled, ring = in motion or waiting. */
  .dot {
    flex-shrink: 0;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    transform: translateY(-3px);
    transition:
      background-color var(--m-state) var(--ease),
      box-shadow var(--m-state) var(--ease);
  }
  .dot.ok {
    background: var(--accent);
  }
  .dot.busy {
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  .dot.quiet {
    box-shadow: inset 0 0 0 1.5px var(--muted);
  }
  .dot.attention {
    background: var(--attention);
  }

  .detail {
    max-width: 34em;
    margin-top: var(--s-2);
    color: var(--muted);
    text-wrap: pretty;
  }
  .notice {
    max-width: 34em;
    margin-top: var(--s-3);
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--attention);
    text-wrap: pretty;
  }

  /* Indent detail under the title text when a dot sits beside it. */
  .title:has(.dot) ~ .notice,
  .title:has(.dot) + .detail,
  .title:has(.dot) ~ .progress {
    margin-left: calc(8px + var(--s-3));
  }

  .progress {
    margin-top: var(--s-6);
  }
  .track {
    height: 2px;
    background: var(--line);
    border-radius: 1px;
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    transform-origin: left center;
    transition: transform var(--m-progress) linear;
  }
  .meta {
    margin-top: var(--s-2);
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--muted);
  }
  .sep {
    margin: 0 var(--s-1);
  }

  .foot {
    display: flex;
    flex-direction: column;
    gap: var(--s-6);
  }

  .actions {
    display: flex;
    gap: var(--s-2);
    min-height: var(--control-h);
  }

  .folders {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--s-2);
  }
  .folders > :global(.route),
  .list {
    align-self: stretch;
  }

  /* One hairline row per folder; scrolls after about five. */
  .list {
    max-height: calc(5 * 44px + 1px);
    overflow-y: auto;
    border-top: 1px solid var(--line);
  }
  .row {
    display: grid;
    grid-template-columns: 8px minmax(0, 1fr) auto 28px;
    align-items: center;
    column-gap: var(--s-3);
    min-height: 44px;
    border-bottom: 1px solid var(--line);
  }
  .dot.small {
    width: 6px;
    height: 6px;
    transform: none;
  }
  .path {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .note {
    grid-column: 3;
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--muted);
  }
  .note.attention {
    color: var(--attention);
  }
  /* The ⋯ button shows on hover, focus or while its menu is open. */
  .menu-slot {
    grid-column: 4;
    opacity: 0;
    transition: opacity var(--m-out) var(--ease);
  }
  .row:hover .menu-slot,
  .row.active .menu-slot,
  .menu-slot:focus-within {
    opacity: 1;
    transition-duration: var(--m-in);
  }

  .link {
    font-size: var(--t-meta);
    line-height: var(--lh-meta);
    color: var(--muted);
    text-decoration: underline;
    text-decoration-color: var(--line-strong);
    text-underline-offset: 3px;
    transition:
      color var(--m-out) var(--ease),
      text-decoration-color var(--m-out) var(--ease);
  }
  @media (hover: hover) {
    .link:hover {
      color: var(--ink);
      text-decoration-color: var(--ink);
      transition-duration: var(--m-in);
    }
  }
</style>
