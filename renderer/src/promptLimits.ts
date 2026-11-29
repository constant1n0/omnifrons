/**
 * Advisory-only 16 KiB prompt cap, mirroring
 * `omnifrons_domain::adapter::AgentPrompt::MAX_BYTES`. A client-side hint
 * to disable Start and Restart early and explain why -- `AgentPrompt::new`
 * on the Rust side is the sole authority on what it accepts, and validates
 * again regardless of what the panel lets through (mirrors `HarnessPanel`'s
 * own `MIN_RATE_HZ`/`MAX_RATE_HZ` advisory-bounds comment, R3-006).
 */
export const PROMPT_MAX_BYTES = 16 * 1024

/** UTF-8 byte length of `text` -- what the 16 KiB cap is actually measured in, not `text.length`. */
export function promptByteLength(text: string): number {
  return new TextEncoder().encode(text).length
}
