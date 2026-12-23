import Anthropic from "@anthropic-ai/sdk";
import type { Model, Usage } from "./model.ts";

export interface ClaudeOptions {
  readonly model?: string;
  /** How much the model thinks and works. "medium" by default. */
  readonly effort?: "low" | "medium" | "high" | "xhigh" | "max";
  /** Longest single answer, thinking included. */
  readonly maxTokens?: number;
  /** A client with its own settings. By default, one that finds its credentials itself. */
  readonly client?: Anthropic;
}

type RunnerTool = Extract<
  Parameters<Anthropic["beta"]["messages"]["toolRunner"]>[0]["tools"][number],
  { run: unknown; input_schema: unknown }
>;

/** Why a run ended early, by the API's stop reason. */
const STOPPED: Readonly<Record<string, string>> = {
  tool_use: "it reached its limit of steps",
  pause_turn: "it reached its limit of steps",
  max_tokens: "the answer was longer than maxTokens",
  refusal: "the model declined",
  model_context_window_exceeded: "the conversation was too long",
};

/** Runs an agent on Claude. */
export function claude(options: ClaudeOptions = {}): Model {
  const { model = "claude-opus-5-6", effort = "medium", maxTokens = 16_000 } = options;
  const client = options.client ?? new Anthropic();
  return async ({ instructions, prompt, tools, maxSteps, signal }) => {
    const runner = client.beta.messages.toolRunner(
      {
        model,
        max_tokens: maxTokens,
        thinking: { type: "adaptive" },
        output_config: { effort },
        // The instructions and tools are the same in every run, and each step adds to the last.
        cache_control: { type: "ephemeral" },
        system: instructions,
        messages: [{ role: "user", content: prompt }],
        tools: tools.map((t): RunnerTool => ({
          type: "custom",
          name: t.name,
          description: t.description,
          input_schema: { ...t.inputSchema, type: "object" },
          // The tool checks its input itself; what it throws goes back to the model.
          parse: (input) => input,
          run: (input) => t.call(input),
        })),
        max_iterations: maxSteps,
        // A message thread can skip the fallback model.
        thread: false,
        betas: ["server-side-fallback-2026-07-01"],
        fallbacks: "default",
      },
      { signal },
    );
    let usage: Usage = { inputTokens: 0, outputTokens: 0, cachedTokens: 0 };
    for await (const { usage: u } of runner) {
      usage = {
        inputTokens: usage.inputTokens + u.input_tokens + (u.cache_creation_input_tokens ?? 0),
        outputTokens: usage.outputTokens + u.output_tokens,
        cachedTokens: usage.cachedTokens + (u.cache_read_input_tokens ?? 0),
      };
    }
    const last = await runner.done();
    const text = last.content
      .flatMap((block) => (block.type === "text" ? [block.text] : []))
      .join("\n");
    const reason = last.stop_reason;
    if (reason === "end_turn" || reason === null) return { text, usage };
    return { text, usage, stopped: STOPPED[reason] ?? reason };
  };
}
