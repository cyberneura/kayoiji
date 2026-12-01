<script lang="ts">
  import { collectAnswers, emptyDraft, setText, toggleOption } from '$ai-chat/questions.ts';
  import type { QuestionItem } from '$ai-chat/types.ts';

  let {
    item,
    onAnswer
  }: {
    item: QuestionItem;
    /** 質問文 → 答え。null は答えずに断る。 */
    onAnswer: (answers: Record<string, string> | null) => void;
  } = $props();

  // 答えの入力途中。質問の並びは変わらないので、初めの並びで作る。
  // svelte-ignore state_referenced_locally
  let drafts = $state(item.questions.map((question) => emptyDraft(question, item.input)));
  const answers = $derived(collectAnswers(item.questions, drafts));
</script>

<div class="flex flex-col gap-2 rounded border border-indigo-300 p-2 dark:border-indigo-700" data-annotate="chat-question">
  {#if item.title}<strong>{item.title}</strong>{/if}
  {#if item.decision}
    {#if item.decision === 'declined'}
      <p class="text-gray-500 dark:text-gray-400">答えませんでした</p>
    {:else}
      {#each Object.entries(item.answers) as [question, answer] (question)}
        <p><span class="text-gray-500 dark:text-gray-400">{question}</span> {answer}</p>
      {/each}
    {/if}
  {:else}
    {#each item.questions as question, index (question.question)}
      <div class="flex flex-col gap-1">
        <p>{question.question}</p>
        {#if question.description}<p class="text-xs text-gray-500 dark:text-gray-400">{question.description}</p>{/if}
        {#if question.options.length > 0}
          <div class="flex flex-wrap gap-1">
            {#each question.options as option (option.label)}
              <button
                type="button"
                data-annotate="button-chat-question-option"
                title={option.description}
                class="rounded border px-2 py-0.5 {drafts[index].selected.includes(option.label)
                  ? 'border-indigo-600 bg-indigo-600 text-white'
                  : 'border-gray-300 bg-white hover:bg-neutral-100 dark:border-gray-600 dark:bg-neutral-800 dark:hover:bg-neutral-700'}"
                onclick={() => toggleOption(question, drafts[index], option.label)}
              >
                {option.label}
              </button>
            {/each}
          </div>
        {/if}
        <input
          data-annotate="input-chat-question"
          class="rounded border border-gray-300 bg-white dark:bg-neutral-800 px-2 py-0.5 dark:border-gray-600"
          type={question.kind === 'number' ? 'number' : 'text'}
          placeholder={question.placeholder || (question.kind === 'choice' ? 'ほかの答え' : '')}
          min={question.min}
          max={question.max}
          step={question.step}
          value={drafts[index].text}
          oninput={(event) => setText(question, drafts[index], event.currentTarget.value)}
        />
      </div>
    {/each}
    <div class="flex gap-2">
      <button
        type="button"
        data-annotate="button-chat-answer"
        class="rounded bg-indigo-600 px-3 py-0.5 text-white hover:bg-indigo-700 disabled:opacity-50"
        disabled={!answers}
        onclick={() => answers && onAnswer(answers)}
      >
        答える
      </button>
      <button
        type="button"
        data-annotate="button-chat-decline"
        class="rounded border border-gray-300 bg-white px-3 py-0.5 hover:bg-neutral-100 dark:border-gray-600 dark:bg-neutral-800 dark:hover:bg-neutral-700"
        onclick={() => onAnswer(null)}
      >
        答えない
      </button>
    </div>
  {/if}
</div>
