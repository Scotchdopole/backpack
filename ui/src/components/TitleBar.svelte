<!--
  Custom title bar: the drag region, the wordmark, and the only three
  controls the window needs. Windows draws the rounded corners and shadow.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import Icon from "./Icon.svelte";
  import { closeWindow, minimizeWindow } from "../lib/shell";

  let {
    view,
    onSettings,
    onBack,
  }: { view: "main" | "details"; onSettings: (() => void) | null; onBack: () => void } = $props();
</script>

<header class="bar" data-tauri-drag-region>
  {#if view === "details"}
    <button class="tool back" type="button" onclick={onBack} aria-label="Back">
      <Icon name="back" />
    </button>
    <h1 class="title" data-tauri-drag-region>Settings</h1>
  {:else}
    <div class="brand" data-tauri-drag-region>
      <Glyph />
      <span data-tauri-drag-region>Backpack</span>
    </div>
  {/if}

  <div class="controls">
    {#if view === "main" && onSettings}
      <button class="tool" type="button" onclick={onSettings} aria-label="Settings">
        <Icon name="settings" />
      </button>
    {/if}
    <button class="caption" type="button" onclick={minimizeWindow} aria-label="Minimize">
      <Icon name="minimize" />
    </button>
    <button class="caption close" type="button" onclick={closeWindow} aria-label="Close">
      <Icon name="close" />
    </button>
  </div>
</header>

<style>
  .bar {
    display: flex;
    align-items: center;
    height: var(--titlebar-h);
    padding-left: var(--s-4);
    flex-shrink: 0;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    font-size: var(--t-meta);
    font-weight: var(--w-medium);
    letter-spacing: var(--tracking-tight);
  }

  .title {
    font-size: var(--t-meta);
    font-weight: var(--w-medium);
    letter-spacing: var(--tracking-tight);
  }

  .controls {
    display: flex;
    align-items: center;
    height: 100%;
    margin-left: auto;
  }

  /* Interface tools (settings, back): quiet until hovered. */
  .tool {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    margin-right: var(--s-2);
    border-radius: var(--r-control);
    color: var(--muted);
    transition:
      color var(--m-out) var(--ease),
      background-color var(--m-out) var(--ease);
  }
  .back {
    margin: 0 var(--s-1) 0 calc(-1 * var(--s-2));
  }

  /* Window caption buttons: Windows 11 proportions. */
  .caption {
    display: grid;
    place-items: center;
    width: 46px;
    height: 100%;
    color: var(--muted);
    transition:
      color var(--m-out) var(--ease),
      background-color var(--m-out) var(--ease);
  }

  @media (hover: hover) {
    .tool:hover,
    .caption:hover {
      color: var(--ink);
      background: var(--hover-fill);
      transition-duration: var(--m-in);
    }
    .close:hover {
      color: #fff;
      background: var(--close-hover);
    }
  }

  .tool:active,
  .caption:active {
    background: var(--raised);
  }
</style>
