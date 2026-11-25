// mock 后端的错误：handler 统一转成契约的 Error 响应。
import type { ErrorCode } from "../api/types";

export class MockHttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: ErrorCode,
    message: string,
    readonly details?: Record<string, unknown>,
  ) {
    super(message);
  }
}
