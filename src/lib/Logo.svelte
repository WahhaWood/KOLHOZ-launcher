<script lang="ts">
  // The KOLHOZ icon, same as src-tauri/icons/source.png.
  import icon from '../assets/kolhoz-icon.png'
  let { size = 26 }: { size?: number } = $props()
</script>

<img src={icon} width={size} height={size} alt="" aria-hidden="true" />
