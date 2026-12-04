<script setup lang="ts">
export type AiIndexProgressPhase =
  | "chunking"
  | "embedding"
  | "indexing"
  | "error";

defineProps<{
  phase: AiIndexProgressPhase;
  embedCurrent?: number;
  embedTotal?: number;
  statusNote?: string;
  errorText?: string;
}>();
</script>

<template>
  <p
    v-if="phase === 'error'"
    class="aiIndexProgressBanner aiIndexProgressBanner--error"
    role="alert"
  >
    索引失败：{{ errorText }}
  </p>
  <div
    v-else
    class="aiIndexProgressBanner"
    role="status"
    aria-live="polite"
  >
    <template v-if="phase === 'chunking'">正在分块…</template>
    <template v-else-if="phase === 'embedding'">
      <div>正在向量化 {{ embedCurrent }} / {{ embedTotal }} …</div>
      <div v-if="statusNote?.trim()" class="aiIndexProgressBanner__note">
        {{ statusNote }}
      </div>
    </template>
    <template v-else>正在写入索引…</template>
  </div>
</template>

<style scoped>
.aiIndexProgressBanner {
  margin: 0;
  font-size: 12px;
  padding: 8px;
  border-radius: 6px;
  line-height: 1.45;
  white-space: pre-wrap;
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--fg);
}

.aiIndexProgressBanner__note {
  margin-top: 4px;
  font-size: 11.5px;
  color: var(--muted);
}

.aiIndexProgressBanner--error {
  background: color-mix(in srgb, #f44 15%, transparent);
}
</style>
