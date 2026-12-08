<script lang="ts">
  import DetailsView from "./components/DetailsView.svelte";
  import MainView from "./components/MainView.svelte";
  import TitleBar from "./components/TitleBar.svelte";
  import type { Action } from "./lib/actions";
  import type { Details, StatusSnapshot } from "./lib/status";

  let {
    initialSnapshot,
    initialDetails,
    initialView,
    onAction,
  }: {
    initialSnapshot: StatusSnapshot;
    initialDetails: Details;
    initialView: "main" | "details";
    /** Returns the next snapshot when the action changes what is shown. */
    onAction: (action: Action, current: StatusSnapshot) => StatusSnapshot | null;
  } = $props();

  // svelte-ignore state_referenced_locally -- props seed local state once
  let snapshot = $state(initialSnapshot);
  // svelte-ignore state_referenced_locally
  let details = $state(initialDetails);
  // svelte-ignore state_referenced_locally
  let view = $state(initialView);

  // Relative times ("2 minutes ago") stay honest without a re-render storm.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });

  const configured = $derived(snapshot.state.kind !== "setup" && snapshot.state.kind !== "connecting");

  function act(action: Action) {
    if (action === "showDetails") {
      view = "details";
      return;
    }
    const next = onAction(action, snapshot);
    if (next) snapshot = next;
  }
</script>

<div class="window">
  <TitleBar {view} onSettings={configured ? () => (view = "details") : null} onBack={() => (view = "main")} />

  <div class="panes" class:showing-details={view === "details"}>
    <div class="pane" inert={view !== "main"}>
      <MainView {snapshot} {now} {act} />
    </div>
    <div class="pane" inert={view !== "details"}>
      <DetailsView {snapshot} {details} {now} setStartAtLogin={(value) => (details.startAtLogin = value)} />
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
    overflow: hidden;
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
