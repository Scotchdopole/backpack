<!--
  A folder row's ⋯ menu: the few things you can do with one folder.
  Opens from the ⋯ button or a right-click on the row (`bind:open`).
-->
<script lang="ts">
  import Icon from "./Icon.svelte";
  import type { FolderAction } from "../lib/actions";
  import type { FolderStatus } from "../lib/status";

  let {
    folder,
    open = $bindable(false),
    up = false,
    folderAct,
    onStop,
  }: {
    folder: FolderStatus;
    open?: boolean;
    /** Open above the button (rows near the bottom of the window). */
    up?: boolean;
    folderAct: (id: number, action: FolderAction) => void;
    /** "Stop backing up…" asks first; the parent shows the question. */
    onStop: (folder: FolderStatus) => void;
  } = $props();

  let root: HTMLElement;
  let button: HTMLButtonElement;
  /** Fixed to the window, beside the button, so a scrolling list can't clip it. */
  let place = $state({ top: 0, bottom: 0, right: 0 });

  function choose(run: () => void) {
    open = false;
    run();
  }

  $effect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (!root.contains(event.target as Node)) open = false;
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") open = false;
    };
    // A transformed ancestor (the sliding panes) is what "fixed" is relative to.
    let frame: Element | null = root.parentElement;
    while (frame && getComputedStyle(frame).transform === "none") frame = frame.parentElement;
    const box = frame?.getBoundingClientRect() ?? new DOMRect(0, 0, window.innerWidth, window.innerHeight);
    const rect = button.getBoundingClientRect();
    place = { top: rect.bottom - box.top + 4, bottom: box.bottom - rect.top + 4, right: box.right - rect.right };
    window.addEventListener("pointerdown", outside);
    window.addEventListener("keydown", escape);
    root.querySelector<HTMLElement>("[role=menuitem]")?.focus({ preventScroll: true });
    return () => {
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("keydown", escape);
    };
  });
</script>

<div class="anchor" bind:this={root}>
  <button
    bind:this={button}
    class="more"
    class:open
    type="button"
    aria-label="More for {folder.name}"
    aria-haspopup="menu"
    aria-expanded={open}
    onclick={() => (open = !open)}
  >
    <Icon name="more" />
  </button>
  {#if open}
    <div
      class="menu"
      role="menu"
      aria-label={folder.name}
      style:top={up ? null : `${place.top}px`}
      style:bottom={up ? `${place.bottom}px` : null}
      style:right="{place.right}px"
    >
      {#if folder.destination}
        <button role="menuitem" type="button" onclick={() => choose(() => folderAct(folder.id, "openInDrive"))}>Open in Drive</button>
      {/if}
      <button role="menuitem" type="button" onclick={() => choose(() => folderAct(folder.id, "openFolder"))}>Open folder</button>
      <button role="menuitem" type="button" onclick={() => choose(() => onStop(folder))}>Stop backing up…</button>
    </div>
  {/if}
</div>

<style>
  .anchor {
    display: flex;
  }

  .more {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: var(--r-control);
    color: var(--muted);
    transition:
      background-color var(--m-out) var(--ease),
      color var(--m-out) var(--ease);
  }
  .more.open {
    background: var(--hover-fill);
    color: var(--ink);
  }
  @media (hover: hover) {
    .more:hover {
      background: var(--hover-fill);
      color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  .menu {
    position: fixed;
    z-index: 1;
    display: flex;
    flex-direction: column;
    min-width: 180px;
    padding: var(--s-1);
    background: var(--raised);
    border: 1px solid var(--line-strong);
    border-radius: var(--r-control);
  }

  [role="menuitem"] {
    padding: var(--s-2) var(--s-3);
    border-radius: var(--s-1);
    text-align: left;
    white-space: nowrap;
    color: var(--ink);
    transition: background-color var(--m-out) var(--ease);
  }
  [role="menuitem"]:focus-visible,
  [role="menuitem"]:hover {
    background: var(--hover-fill);
  }
</style>
