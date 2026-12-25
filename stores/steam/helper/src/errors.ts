// SPDX-License-Identifier: MIT
export class SafeError extends Error {
  readonly retryAfterSeconds?: number;
  constructor(
    message: string,
    readonly code?: string,
    retryAfter?: number,
  ) {
    super(message);
    this.retryAfterSeconds = boundedRetryAfter(retryAfter);
  }
}
export function boundedRetryAfter(value: unknown): number | undefined {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 0 &&
    value <= 3600
    ? value
    : undefined;
}
