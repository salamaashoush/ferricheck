import { Check, ChevronRight, X } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Panel } from "#/components/app/page";
import { Redacted } from "#/components/app/run/common";
import { AssertionTable, Body, Exchange, HopChain, contentTypeOf } from "#/components/app/run/http";
import type { Detail } from "#/components/app/run/types";
import { ms } from "#/lib/format";

type DnsAnswer = NonNullable<Detail["dns"]>;
type DnsRecord = DnsAnswer["records"][number];
type ApiStep = NonNullable<Detail["apiSteps"]>[number];

const RECORD_COLUMNS: Column<DnsRecord>[] = [
  {
    id: "type",
    header: "Type",
    width: "w-20",
    cell: (r) => <span className="font-mono type-meta">{r.recordType}</span>,
  },
  {
    id: "value",
    header: "Value",
    grow: true,
    cell: (r) => (
      <span className="truncate font-mono type-meta" title={r.value}>
        {r.value}
      </span>
    ),
  },
  { id: "ttl", header: "TTL", align: "end", width: "w-24", cell: (r) => `${r.ttl} s` },
];

/** What a DNS check's resolver answered. */
export function DnsRecords({ answer }: { answer: DnsAnswer }) {
  return (
    <div className="flex flex-col gap-2">
      <p className="text-muted-foreground">
        {answer.records.length === 0
          ? "No records of this type."
          : `${answer.records.length} ${answer.records.length === 1 ? "record" : "records"}`}
        {answer.nameserver ? `, from ${answer.nameserver}` : ", from the runner's resolver"}.
      </p>
      {answer.records.length > 0 && (
        <DataTable
          label="Records"
          density="compact"
          rows={answer.records}
          rowKey={(r) => `${r.recordType}${r.value}`}
          columns={RECORD_COLUMNS}
        />
      )}
    </div>
  );
}

type TcpExchange = NonNullable<Detail["tcp"]>;

function bytes(n: number): string {
  return `${n} ${n === 1 ? "byte" : "bytes"}`;
}

/** What a TCP check sent over the connection and what came back. */
export function TcpConversation({ exchange }: { exchange: TcpExchange }) {
  const ending = exchange.closed ? "then the server closed the connection" : "then the server went quiet";
  return (
    <div className="flex flex-col gap-2">
      <p className="text-muted-foreground">
        Connected to <span className="font-mono type-meta">{exchange.address}</span>
        {exchange.sentBytes > 0 ? `, sent ${bytes(exchange.sentBytes)}` : ""}
        {exchange.read
          ? exchange.receivedBytes > 0
            ? `, received ${bytes(exchange.receivedBytes)}, ${ending}.`
            : ", received nothing."
          : "; no assertion reads the response, so the connection closed at once."}
      </p>
      {exchange.received && (
        <pre className="max-h-80 overflow-auto rounded-md border bg-sunken px-3 py-2 font-mono type-meta leading-5 break-all whitespace-pre-wrap">
          <Redacted text={exchange.received} />
        </pre>
      )}
    </div>
  );
}

function StepRow({
  step,
  index,
  open,
  onToggle,
}: {
  step: ApiStep;
  index: number;
  open: boolean;
  onToggle: () => void;
}) {
  const failed = step.status === "failed" || step.status === "error";
  const request = step.exchange?.request;
  return (
    <li>
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
      >
        <ChevronRight
          aria-hidden
          className={cn("size-4 shrink-0 text-faint transition-transform", open && "rotate-90")}
        />
        {failed ? (
          <X aria-label="Failed" className="size-4 shrink-0 text-bad-foreground" />
        ) : (
          <Check aria-label="Passed" className="size-4 shrink-0 text-ok-foreground" />
        )}
        <span className="min-w-0 flex-1">
          <span className="block truncate">
            <span className="mr-1.5 text-faint tabular-nums">{index + 1}</span>
            {step.name}
          </span>
          {request && (
            <span className="block truncate font-mono type-meta text-muted-foreground">
              {request.method} <Redacted text={request.url} />
            </span>
          )}
        </span>
        {(step.extracted ?? []).length > 0 && (
          <span className="hidden font-mono type-meta text-faint sm:inline">
            sets {(step.extracted ?? []).join(", ")}
          </span>
        )}
        <span className="type-meta text-faint tabular-nums">{ms(step.durationMs)}</span>
      </button>
      {open && (
        <div className="flex flex-col gap-3 border-t bg-sunken/40 px-4 py-3">
          {step.error && (
            <p className="break-words text-bad-foreground">
              <Redacted text={step.error} />
            </p>
          )}
          {(step.assertions ?? []).length > 0 && <AssertionTable assertions={step.assertions ?? []} />}
          {step.exchange?.hops && step.exchange.hops.length > 0 && <HopChain hops={step.exchange.hops} />}
          {step.exchange ? (
            <Exchange exchange={step.exchange} response={step.response} assertions={step.assertions ?? []} />
          ) : (
            step.response && (
              <Body body={step.response.bodyPreview} contentType={contentTypeOf(step.response.headers)} />
            )
          )}
        </div>
      )}
    </li>
  );
}

/** Each request of a multistep check, the failing one open. */
export function ApiSteps({ steps, planned }: { steps: ApiStep[]; planned?: number }) {
  const failing = steps.findIndex((s) => s.status === "failed" || s.status === "error");
  const [open, setOpen] = useState<number | undefined>(failing >= 0 ? failing : undefined);
  const skipped = planned !== undefined ? planned - steps.length : 0;
  return (
    <Panel>
      <ol className="divide-y">
        {steps.map((step, index) => (
          <StepRow
            key={index}
            step={step}
            index={index}
            open={open === index}
            onToggle={() => setOpen(open === index ? undefined : index)}
          />
        ))}
      </ol>
      {skipped > 0 && (
        <p className="border-t px-4 py-2 type-meta text-faint">
          {skipped} later {skipped === 1 ? "step" : "steps"} did not run.
        </p>
      )}
    </Panel>
  );
}
