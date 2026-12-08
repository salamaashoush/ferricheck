import createClient from "openapi-fetch";
import { notFound } from "@tanstack/react-router";
import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeader } from "@tanstack/react-start/server";
import { requireApiTarget } from "#/server/api-target";
import type { components, paths } from "./schema";

export type Schemas = components["schemas"];

/** Thrown for any non-2xx answer; `code` is the API's stable error code. */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  /** The input field at fault (`config.url`), when the API names one. */
  readonly field?: string;

  constructor(status: number, code: string, message: string, field?: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.field = field;
  }
}

// In the browser every call is same-origin and proxied. During server
// rendering there is no origin, so calls go straight to the control plane
// and carry the visitor's session cookie with them.
const baseUrl = createIsomorphicFn()
  .server(() => requireApiTarget())
  .client(() => "");

const forwardedCookie = createIsomorphicFn()
  .server(() => getRequestHeader("cookie"))
  .client(() => undefined);

export const api = createClient<paths>({ baseUrl: baseUrl() });

api.use({
  onRequest({ request }) {
    const cookie = forwardedCookie();
    if (cookie) request.headers.set("cookie", cookie);
    return request;
  },
});

type Result<T> = { data?: T; error?: unknown; response: Response };

/** Awaits an openapi-fetch call, returning its data or throwing `ApiError`. */
export async function unwrap<T>(call: Promise<Result<T>>): Promise<T> {
  const { data, error, response } = await call;
  if (!response.ok) {
    const body = error as { error?: { code?: string; message?: string; field?: string } } | undefined;
    throw new ApiError(
      response.status,
      body?.error?.code ?? "error",
      body?.error?.message ?? response.statusText,
      body?.error?.field,
    );
  }
  return data as T;
}

/**
 * For page data: like `unwrap`, but a 404 becomes the router's not-found,
 * which survives server rendering where a custom error class does not.
 */
export async function load<T>(call: Promise<Result<T>>): Promise<T> {
  try {
    return await unwrap(call);
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) throw notFound();
    throw error;
  }
}

/** The items of a list the server answers whole, as its one page. */
export async function loadItems<T>(call: Promise<Result<{ items: T[] }>>): Promise<T[]> {
  return (await load(call)).items;
}

/** `loadItems` for a call whose 404 is the caller's to handle. */
export async function unwrapItems<T>(call: Promise<Result<{ items: T[] }>>): Promise<T[]> {
  return (await unwrap(call)).items;
}

/** Every item of a paged list, asking for each page after the last. */
export async function loadEvery<T>(
  page: (before: string | undefined) => Promise<Result<{ items: T[]; nextCursor?: string | null }>>,
): Promise<T[]> {
  const all: T[] = [];
  let before: string | undefined;
  do {
    const answer = await load(page(before));
    all.push(...answer.items);
    before = answer.nextCursor ?? undefined;
  } while (before);
  return all;
}

/**
 * A server message as a sentence for display. The API writes its messages
 * lower case and unpunctuated, as logs want them ("webhook URLs must use
 * https"); people read them under a field or after an alert's title.
 */
export function sentence(message: string): string {
  const text = message.trim();
  if (!text) return text;
  const capital = `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
  return /[.!?…:)]$/.test(capital) ? capital : `${capital}.`;
}

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return sentence(error.message);
  return "Something went wrong.";
}
