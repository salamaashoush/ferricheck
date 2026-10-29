import type { Schemas } from "#/api/client";
import type { NetworkLog, Run, RunContext } from "#/api/queries";

export type { NetworkLog, Run, RunContext };
export type Detail = Run["detail"];
export type Step = NonNullable<Detail["steps"]>[number];
export type Frame = NonNullable<NetworkLog["frames"]>[number];
export type NetworkEntry = NonNullable<NetworkLog["entries"]>[number];
export type ConsoleEntry = NonNullable<NetworkLog["console"]>[number];
export type PageError = NonNullable<Detail["pageErrors"]>[number];
export type ScriptMetric = Schemas["ScriptMetric"];
export type ScriptNote = Schemas["ScriptNote"];
export type HttpExchange = NonNullable<Detail["exchange"]>;
export type HttpHop = HttpExchange["hops"][number];
export type Assertion = Schemas["AssertionResult"];
export type RunDiff = NonNullable<RunContext["diff"]>;

/** Builds the URL a frame is served at, inside the run's trace. */
export type FrameUrl = (frame: Frame) => string;
