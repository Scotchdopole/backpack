<!--
  The main window: one status, an optional progress line, where the backup
  goes, and at most two actions. Everything else lives in Settings.
-->
<script lang="ts">
  import Button from "./Button.svelte";
  import GoogleButton from "./GoogleButton.svelte";
  import Route from "./Route.svelte";
  import type { Action } from "../lib/actions";
  import { describe } from "../lib/copy";
  import { bytes, count } from "../lib/format";
  import type { StatusSnapshot } from "../lib/status";

  let {
    snapshot,
    now,
    notice,
    act,
  }: { snapshot: StatusSnapshot; now: number; notice: string | null; act: (action: Action) => void } = $props();

  const copy = $derived(describe(snapshot, now));
  const state = $derived(snapshot.state);
  const step = $derived(
    state.kind === "setup" ? ["chooseFolder", "connectDrive", "startAtLogin"].indexOf(state.step) + 1 : null,
  );
  const progress = $derived(snapshot.progress);
  const fraction = $derived(
    progress && progress.bytesTotal > 0 ? Math.min(progress.bytesDone / progress.bytesTotal, 1) : 0,
  );
</script>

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
    {#if snapshot.localFolder || snapshot.destination}
      <Route localFolder={snapshot.localFolder} destination={snapshot.destination} />
    {/if}

    <div class="actions">
      {#if state.kind === "setup" && state.step === "chooseFolder"}
        <Button variant="primary" onclick={() => act("chooseFolder")}>Choose folder</Button>
      {:else if state.kind === "setup" && state.step === "connectDrive"}
        <GoogleButton onclick={() => act("connectGoogle")} />
      {:else if state.kind === "setup" && state.step === "startAtLogin"}
        <Button variant="primary" onclick={() => act("enableStartAtLogin")}>Start at sign-in</Button>
        <Button onclick={() => act("skipStartAtLogin")}>Not now</Button>
      {:else if state.kind === "connecting"}
        <Button onclick={() => act("cancelConnect")}>Cancel</Button>
      {:else if state.kind === "confirmDestination"}
        <Button variant="primary" onclick={() => act("continueExistingBackup")}>Continue this backup</Button>
        <Button onclick={() => act("startNewBackup")}>Start a new one</Button>
      {:else if state.kind === "paused"}
        <Button variant="primary" onclick={() => act("resume")}>Resume backup</Button>
      {:else if state.kind === "needsAttention"}
        {#if state.reason.kind === "signInAgain"}
          <GoogleButton onclick={() => act("connectGoogle")} />
        {:else if state.reason.kind === "driveFull"}
          <Button onclick={() => act("openDriveStorage")}>Open Drive storage</Button>
        {:else if state.reason.kind === "destinationTrashed"}
          <Button variant="primary" onclick={() => act("startNewBackup")}>Start a new backup folder</Button>
          <Button onclick={() => act("openDriveTrash")}>Open trash</Button>
        {:else if state.reason.kind === "destinationMissing"}
          <Button variant="primary" onclick={() => act("startNewBackup")}>Start a new backup folder</Button>
        {:else}
          <Button onclick={() => act("showDetails")}>Show files</Button>
        {/if}
      {:else if state.kind !== "folderNotFound"}
        <Button onclick={() => act("pause")}>Pause backup</Button>
      {/if}
    </div>
  </div>
</section>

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
</style>
