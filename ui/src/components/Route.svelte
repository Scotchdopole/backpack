<!-- Where the backup comes from and where it goes. Two hairline-ruled rows. -->
<script lang="ts">
  import DriveLogo from "./DriveLogo.svelte";

  let { localFolder, destination }: { localFolder: string | null; destination: string | null } = $props();
</script>

<dl class="route">
  {#if localFolder}
    <div class="row">
      <dt>From</dt>
      <dd title={localFolder}>{localFolder}</dd>
    </div>
  {/if}
  {#if destination}
    <div class="row">
      <dt>To</dt>
      <dd title={destination}>
        <span class="logo"><DriveLogo /></span>
        <span class="path">{destination}</span>
      </dd>
    </div>
  {/if}
</dl>

<style>
  .route {
    border-top: 1px solid var(--line);
  }

  .row {
    display: grid;
    grid-template-columns: 48px 1fr;
    align-items: center;
    min-height: 44px;
    border-bottom: 1px solid var(--line);
  }

  dt {
    font-size: var(--t-meta);
    color: var(--muted);
  }

  dd {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .logo {
    display: flex;
    flex-shrink: 0;
  }

  .path {
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
