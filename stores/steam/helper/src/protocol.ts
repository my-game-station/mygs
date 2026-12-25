// SPDX-License-Identifier: MIT
import { SafeError } from "./storage";
import { boundedRetryAfter } from "./errors";
export interface TransferProgress {
  downloaded_bytes: number;
  total_bytes: number;
  bytes_per_second?: number;
  eta_seconds?: number;
}
export type ReportProgress = (
  n: number,
  message: string,
  details?: TransferProgress,
) => void;
export type Handler = (
  operation: string,
  payload: Record<string, any>,
  signal: AbortSignal,
  progress: ReportProgress,
) => Promise<any>;
export class Protocol {
  private requests = new Map<string, AbortController>();
  constructor(
    private handler: Handler,
    private output: (line: string) => void,
  ) {}
  private write(value: unknown) {
    this.output(JSON.stringify(value) + "\n");
  }
  async accept(line: string) {
    let id = "";
    let controller: AbortController | undefined;
    try {
      if (Buffer.byteLength(line) > 1024 * 1024)
        throw new SafeError("Request is too large");
      const request = JSON.parse(line);
      if (
        !request ||
        typeof request !== "object" ||
        typeof request.id !== "string" ||
        !request.id ||
        request.id.length > 128
      )
        throw new SafeError("Invalid request ID");
      id = request.id;
      if (
        typeof request.operation !== "string" ||
        !request.payload ||
        typeof request.payload !== "object" ||
        Array.isArray(request.payload)
      )
        throw new SafeError("Invalid request");
      if (this.requests.has(id)) throw new SafeError("Duplicate request ID");
      if (request.operation === "cancel") {
        const active = this.requests.get(request.payload.request_id);
        active?.abort();
        this.write({ id, ok: true, result: { cancelled: !!active } });
        return;
      }
      controller = new AbortController();
      this.requests.set(id, controller);
      const result = await this.handler(
        request.operation,
        request.payload,
        controller.signal,
        (progress, message, details) => {
          if (Number.isFinite(progress))
            this.write({
              event: "progress",
              request_id: id,
              progress: Math.max(0, Math.min(1, progress)),
              message,
              ...details,
            });
        },
      );
      this.write({ id, ok: true, result });
    } catch (error) {
      const message =
        error instanceof SafeError
          ? error.message
          : controller?.signal.aborted
            ? "Operation cancelled"
            : "Steam operation failed. Retry or reconnect your account";
      this.write({
        id,
        ok: false,
        error: message,
        ...(error instanceof SafeError && error.code
          ? { error_code: error.code }
          : {}),
        ...(error instanceof SafeError &&
        error.code === "rate_limited" &&
        boundedRetryAfter(error.retryAfterSeconds) !== undefined
          ? { retry_after: boundedRetryAfter(error.retryAfterSeconds) }
          : {}),
      });
    } finally {
      if (controller) this.requests.delete(id);
    }
  }
  cancelAll() {
    for (const request of this.requests.values()) request.abort();
  }
}
