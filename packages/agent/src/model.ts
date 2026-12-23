/** A tool with its context bound, as a model adapter calls it. */
export interface ModelTool {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: Readonly<Record<string, unknown>>;
  /** Throws when the call fails; the message is for the model. */
  readonly call: (input: unknown) => Promise<string>;
}

export interface ModelTask {
  /** The same in every run of an agent, so that providers can cache it. */
  readonly instructions: string;
  readonly prompt: string;
  readonly tools: readonly ModelTool[];
  /** Model calls that the run may make. */
  readonly maxSteps: number;
  readonly signal: AbortSignal;
}

export interface Usage {
  readonly inputTokens: number;
  readonly outputTokens: number;
  /** Input tokens that came from a cache; not part of `inputTokens`. */
  readonly cachedTokens: number;
}

export interface ModelResult {
  /** The model's last message. */
  readonly text: string;
  readonly usage?: Usage;
  /** Why the model ended before it was done, such as a refusal or the step limit. */
  readonly stopped?: string;
}

/**
 * Runs one task to its end: calls the model, runs the tools that it asks for and repeats. The
 * adapter owns the loop, since providers differ in how a conversation has to be sent back.
 */
export type Model = (task: ModelTask) => Promise<ModelResult>;
