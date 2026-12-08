<!--
  The one button. Primary marks the single main action of a view;
  everything else is secondary. Never a third style.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    variant = "secondary",
    onclick,
    children,
  }: { variant?: "primary" | "secondary"; onclick: () => void; children: Snippet } = $props();
</script>

<button class="button {variant}" type="button" {onclick}>{@render children()}</button>

<style>
  .button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--s-2);
    height: var(--control-h);
    padding: 0 var(--s-4);
    border-radius: var(--r-control);
    font-size: var(--t-body);
    font-weight: var(--w-medium);
    letter-spacing: var(--tracking-tight);
    white-space: nowrap;
    transition:
      background-color var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease),
      transform var(--m-out) var(--ease);
  }

  .primary {
    background: var(--ink);
    color: var(--ground);
  }

  .secondary {
    border: 1px solid var(--line-strong);
    color: var(--ink);
  }

  @media (hover: hover) {
    .button:hover {
      transform: translateY(-1px);
      transition-duration: var(--m-in);
    }
    .primary:hover {
      background: var(--ink-step);
    }
    .secondary:hover {
      background: var(--hover-fill);
      border-color: rgb(237 235 230 / 0.36);
    }
  }

  .button:active {
    transform: translateY(1px) scale(0.985);
    transition-duration: var(--m-press);
  }
</style>
