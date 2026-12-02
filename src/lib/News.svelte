<script lang="ts">
  import type { NewsItem } from './api'
  import Icon from './Icon.svelte'

  /** `items`: what to show, newest first; closing marks every published item read. */
  let { items, onclose }: { items: NewsItem[]; onclose: () => void } = $props()

  const date = (secs: number) => new Date(secs * 1000).toLocaleDateString('ru-RU', { day: 'numeric', month: 'long', year: 'numeric' })

  /** Paragraphs split by a blank line; lines starting with `- ` are a list. */
  function blocks(body: string) {
    return body
      .trim()
      .split(/\n\s*\n/)
      .map((block) => {
        const lines = block.split('\n').map((l) => l.trim()).filter(Boolean)
        const list = lines.every((l) => l.startsWith('- '))
        return { list, lines: list ? lines.map((l) => l.slice(2)) : lines }
      })
      .filter((b) => b.lines.length)
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<!-- Closes only by its own buttons or Escape: a click beside it is no "read". -->
<div class="overlay">
<div class="sheet" role="dialog" aria-modal="true" aria-label="Что нового">
  <header>
    <h2>Что нового</h2>
    <button class="x" aria-label="Закрыть" onclick={onclose}><Icon name="x" size={16} /></button>
  </header>

  <div class="list">
    {#each items as item (item.id)}
      <article>
        <div class="meta">
          <span>{date(item.date)}</span>
          {#if item.unread}<span class="tag new">Новое</span>{/if}
        </div>
        <h3>{item.title}</h3>
        {#each blocks(item.body) as block}
          {#if block.list}
            <ul>{#each block.lines as line}<li>{line}</li>{/each}</ul>
          {:else}
            <p>{#each block.lines as line, i}{#if i}<br />{/if}{line}{/each}</p>
          {/if}
        {/each}
      </article>
    {:else}
      <p class="empty">Новостей пока нет.</p>
    {/each}
  </div>

  <button class="btn primary" onclick={onclose}>Понятно</button>
</div>
</div>

<style>
  /* Centred by grid, not by translate(-50%): an odd size would put the sheet on half pixels and blur its edges. */
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: grid;
    place-items: center;
    padding: 24px 16px;
    background: rgba(4, 7, 16, 0.6);
    backdrop-filter: blur(3px);
  }
  .sheet {
    width: min(520px, 100%);
    max-height: 100%;
    min-height: 0;
    padding: 18px;
    border-radius: 14px;
    background: var(--panel);
    border: 1px solid var(--stroke);
    box-shadow: 0 24px 60px rgba(0, 0, 0, 0.5);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  h2 {
    margin: 0;
    font-family: var(--display);
    font-size: 20px;
  }
  .x {
    width: 28px;
    height: 28px;
    border-radius: 6px;
    color: var(--ink-soft);
  }
  .x:hover {
    background: var(--surface-hi);
  }
  .list {
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  article {
    padding: 13px 15px;
    border-radius: 10px;
    background: var(--surface);
    border: 1px solid var(--rule);
  }
  .meta {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--muted);
    font-size: 12px;
  }
  .tag {
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--surface-hi);
    color: var(--ink-soft);
  }
  .tag.new {
    background: color-mix(in srgb, var(--accent) 16%, transparent);
    color: var(--accent);
  }
  h3 {
    margin: 6px 0 4px;
    font-size: 15px;
  }
  p,
  ul {
    margin: 6px 0 0;
    color: var(--ink-soft);
    line-height: 1.5;
  }
  ul {
    padding-left: 18px;
  }
  .empty {
    color: var(--muted);
  }
  /* A whole-pixel width: sized by its text, the right-aligned button's left edge fell on a fraction of a pixel and
     WebKit drew stray pixels at its left corners. */
  .btn {
    align-self: flex-end;
    width: 120px;
    height: 34px;
    justify-content: center;
    padding: 0;
    border: 0;
  }
</style>
