<script lang="ts">
  import DetailsView from "./components/DetailsView.svelte";
  import MainView from "./components/MainView.svelte";
  import TitleBar from "./components/TitleBar.svelte";
  import type { Action, FolderAction } from "./lib/actions";
  import { errorText } from "./lib/copy";
  import type { Backend } from "./lib/shell";
  import type { Details, FolderStatus, StatusSnapshot } from "./lib/status";

  let {
    backend,
    initialSnapshot,
    initialDetails,
    initialView,
  }: {
    backend: Backend;
    initialSnapshot: StatusSnapshot;
    initialDetails: Details;
    initialView: "main" | "details";
  } = $props();

  // svelte-ignore state_referenced_locally -- props seed local state once
  let snapshot = $state(initialSnapshot);
  // svelte-ignore state_referenced_locally
  let details = $state(initialDetails);
  // svelte-ignore state_referenced_locally
  let view = $state(initialView);
  /** What went wrong with the last action, if anything. */
  let notice = $state<string | null>(null);
  /** Settings always opens on Backup. */
  let tab = $state<"backup" | "app">("backup");
  /** A folder whose "Stop backing up" waits for a yes, on the main view. */
  let stopping = $state<FolderStatus | null>(null);

  $effect(() =>
    backend.subscribe((next) => {
      snapshot = next;
      if (view === "details") void refreshDetails();
    }),
  );

  async function refreshDetails() {
    details = await backend.details();
  }

  function showDetails() {
    tab = "backup";
    view = "details";
    void refreshDetails();
  }

  // Relative times ("2 minutes ago") stay honest without a re-render storm.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });

  const configured = $derived(snapshot.state.kind !== "setup" && snapshot.state.kind !== "connecting");

  async function act(action: Action) {
    if (action === "showDetails") {
      showDetails();
      return;
    }
    notice = null;
    const error = await backend.act(action);
    if (error) notice = errorText(error);
    if (view === "details") void refreshDetails();
  }

  async function folderAct(id: number, action: FolderAction) {
    notice = null;
    const error = await backend.folderAct(id, action);
    if (error) notice = errorText(error);
    if (view === "details") void refreshDetails();
  }

  function askStop(folder: FolderStatus | null) {
    stopping = folder;
    if (folder) view = "main";
  }

  async function setStartAtLogin(enabled: boolean) {
    const error = await backend.setStartAtLogin(enabled);
    if (error) notice = errorText(error);
    void refreshDetails();
  }
</script>

<div class="window">
  <TitleBar {view} onSettings={configured ? showDetails : null} onBack={() => (view = "main")} />

  <div class="panes" class:showing-details={view === "details"}>
    <div class="pane" inert={view !== "main"}>
      <MainView {snapshot} {now} {notice} {act} {folderAct} {stopping} onStop={askStop} />
    </div>
    <div class="pane" inert={view !== "details"}>
      <DetailsView {snapshot} {details} {now} bind:tab {act} {folderAct} onStop={askStop} {setStartAtLogin} />
    </div>
  </div>
</div>

<style>
  .window {
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  /* Two panes side by side; Settings slides in from the right. */
  .panes {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: 100% 100%;
    /* clip, not hidden: nothing can scroll the panes sideways. */
    overflow: clip;
  }

  .pane {
    min-height: 0;
    transition:
      transform var(--m-slide) var(--ease),
      opacity var(--m-slide) var(--ease);
  }

  .pane:last-child {
    opacity: 0;
  }

  .showing-details .pane {
    transform: translateX(-100%);
  }
  .showing-details .pane:first-child {
    opacity: 0;
  }
  .showing-details .pane:last-child {
    opacity: 1;
  }
</style>
