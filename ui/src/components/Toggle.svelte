<!-- An on/off switch. The whole row is the label, so it is easy to hit. -->
<script lang="ts">
  let { checked, label, onchange }: { checked: boolean; label: string; onchange: (value: boolean) => void } =
    $props();
</script>

<button class="toggle" type="button" role="switch" aria-checked={checked} onclick={() => onchange(!checked)}>
  <span class="label">{label}</span>
  <span class="track" aria-hidden="true"><span class="knob"></span></span>
</button>

<style>
  .toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-4);
    width: 100%;
    min-height: 44px;
    text-align: left;
  }

  .track {
    flex-shrink: 0;
    position: relative;
    width: 32px;
    height: 18px;
    border-radius: 9px;
    background: var(--raised);
    box-shadow: inset 0 0 0 1px var(--line-strong);
    transition:
      background-color var(--m-state) var(--ease),
      box-shadow var(--m-state) var(--ease);
  }

  .knob {
    position: absolute;
    top: 3px;
    left: 3px;
    width: 12px;
    height: 12px;
    border-radius: 50%;
    background: var(--muted);
    transition:
      transform var(--m-state) var(--ease),
      background-color var(--m-state) var(--ease);
  }

  .toggle[aria-checked="true"] .track {
    background: var(--accent);
    box-shadow: none;
  }
  .toggle[aria-checked="true"] .knob {
    background: var(--ground);
    transform: translateX(14px);
  }
</style>
