<!--
  The complete icon set. Line icons on a 24px grid, 1.5px stroke.
  Paths for settings, back, external and more are from Lucide (ISC licence,
  see docs/THIRD_PARTY.md); the window controls follow Windows 11's
  10px caption glyphs. Add an icon only when a screen truly needs one.
-->
<script lang="ts" module>
  export type IconName = "settings" | "back" | "external" | "more" | "minimize" | "close";
</script>

<script lang="ts">
  let { name, size = 16 }: { name: IconName; size?: number } = $props();

  const caption = $derived(name === "minimize" || name === "close");
</script>

{#if caption}
  <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1" aria-hidden="true">
    {#if name === "minimize"}
      <path d="M0 5.5h10" />
    {:else}
      <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" />
    {/if}
  </svg>
{:else}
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
    {#if name === "settings"}
      <path
        d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"
      />
      <circle cx="12" cy="12" r="3" />
    {:else if name === "back"}
      <path d="m15 18-6-6 6-6" />
    {:else if name === "external"}
      <path d="M15 3h6v6" />
      <path d="M10 14 21 3" />
      <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
    {:else if name === "more"}
      <circle cx="5" cy="12" r="1" />
      <circle cx="12" cy="12" r="1" />
      <circle cx="19" cy="12" r="1" />
    {/if}
  </svg>
{/if}
