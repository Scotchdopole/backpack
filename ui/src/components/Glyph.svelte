<!--
  The Backpack glyph: a bag with a carry loop and a front pocket.
  Drawn on a 24px grid with a 1.5px stroke so it holds up at 16px.
  The same paths live in assets/brand/glyph.svg — keep them in step.
-->
<script lang="ts">
  let { size = 16 }: { size?: number } = $props();
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width="1.5"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
>
  <path d="M9 6.5V5a3 3 0 0 1 6 0v1.5" />
  <rect x="4.75" y="6.5" width="14.5" height="14.75" rx="4" />
  <path d="M8.5 21.25V16a1.75 1.75 0 0 1 1.75-1.75h3.5A1.75 1.75 0 0 1 15.5 16v5.25" />
</svg>
