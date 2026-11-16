/// <reference types="node" />
import { createHmac } from "node:crypto";
import { createServer } from "node:http";
import type { ServerResponse } from "node:http";

// The end-to-end stack's Stripe: the prices and the meters the control
// plane reads its plan catalogue from (browser minutes, and the agent's
// cents past its credit), Checkout, subscriptions, the portal and meter
// events, with the webhooks Stripe would send. It keeps everything in
// memory.
//   FERRICHECK_API_URL=... STRIPE_WEBHOOK_SECRET=... bun scripts/fake-stripe.ts <port>
// A Checkout session's URL is a page here: opening it subscribes the
// organization, as paying would, and returns to the app.
//   POST /control/subscription {"org": "<organization id>", "status": "past_due"}
// changes the organization's subscription and tells the control plane.
//   GET /control/events lists the meter events received.
//   GET /control/cancelled lists the subscriptions cancelled outright.

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-stripe.ts <port>");
const api = process.env.FERRICHECK_API_URL ?? "";
const secret = process.env.STRIPE_WEBHOOK_SECRET ?? "";

const PLANS = {
  pro: { base: 2900, included: 2000, rate: "0.25" },
  team: { base: 9900, included: 10_000, rate: "0.2" },
} as const;
/** The agent's price: each cent of model cost past a plan's credit. */
const AGENT_RATE = "1.3";
const METERS: Record<string, string> = { mtr_browser: "browser_minutes", mtr_agent: "agent_cents" };
type PlanName = keyof typeof PLANS;

type Item = { id: string; price: { id: string }; current_period_start: number; current_period_end: number };
type Subscription = {
  id: string;
  object: "subscription";
  customer: string;
  status: string;
  start_date: number;
  trial_end: number | null;
  cancel_at: number | null;
  cancel_at_period_end: boolean;
  metadata: { org_id: string };
  items: { data: Item[] };
};
type Session = { id: string; form: URLSearchParams };

const sessions = new Map<string, Session>();
const subscriptions = new Map<string, Subscription>();
const events: Record<string, string>[] = [];
const identifiers = new Set<string>();
const cancelled: string[] = [];
let next = 1;

const now = () => Math.floor(Date.now() / 1000);
const DAY = 86_400;

function json(response: ServerResponse, status: number, body: unknown) {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
}

function refuse(response: ServerResponse, status: number, code: string, message: string) {
  json(response, status, { error: { code, message } });
}

function price(id: string, expand: boolean) {
  if (id === "price_agent")
    return {
      id,
      currency: "usd",
      billing_scheme: "per_unit",
      unit_amount: null,
      unit_amount_decimal: AGENT_RATE,
      recurring: { interval: "month", usage_type: "metered", meter: "mtr_agent" },
    };
  const match = /^price_(pro|team)(_usage)?$/.exec(id);
  if (!match) return undefined;
  const plan = PLANS[match[1] as PlanName];
  if (!match[2])
    return {
      id,
      currency: "usd",
      billing_scheme: "per_unit",
      unit_amount: plan.base,
      unit_amount_decimal: String(plan.base),
      recurring: { interval: "month", usage_type: "licensed" },
    };
  return {
    id,
    currency: "usd",
    billing_scheme: "tiered",
    tiers_mode: "graduated",
    unit_amount: null,
    unit_amount_decimal: null,
    recurring: { interval: "month", usage_type: "metered", meter: "mtr_browser" },
    // Stripe leaves tiers out unless they are asked for.
    ...(expand
      ? {
          tiers: [
            { up_to: plan.included, unit_amount_decimal: "0", flat_amount: null },
            { up_to: null, unit_amount_decimal: plan.rate, flat_amount: null },
          ],
        }
      : {}),
  };
}

async function notify(type: string, object: unknown) {
  const body = JSON.stringify({ type, data: { object } });
  const timestamp = now();
  const signature = createHmac("sha256", secret).update(`${timestamp}.${body}`).digest("hex");
  const answer = await fetch(`${api}/api/v1/billing/webhook`, {
    method: "POST",
    headers: { "content-type": "application/json", "stripe-signature": `t=${timestamp},v1=${signature}` },
    body,
  });
  if (!answer.ok) throw new Error(`the control plane answered the ${type} webhook with ${answer.status}`);
}

function subscribe(session: Session): Subscription {
  const form = session.form;
  const org = form.get("client_reference_id") ?? "";
  const trial = Number(form.get("subscription_data[trial_period_days]") ?? 0);
  // Begun two hours ago, so the hour a spec works in is wholly inside the
  // subscription: usage in the hour one starts in is never reported.
  const start = now() - 2 * 3600;
  const end = now() + (trial > 0 ? trial : 30) * DAY;
  const id = `sub_e2e_${next++}`;
  const item = (suffix: string, priceId: string): Item => ({
    id: `si_${id}_${suffix}`,
    price: { id: priceId },
    current_period_start: start,
    current_period_end: end,
  });
  const subscription: Subscription = {
    id,
    object: "subscription",
    customer: form.get("customer") ?? `cus_e2e_${org}`,
    status: trial > 0 ? "trialing" : "active",
    start_date: start,
    trial_end: trial > 0 ? end : null,
    cancel_at: null,
    cancel_at_period_end: false,
    metadata: { org_id: org },
    items: {
      data: [
        item("base", form.get("line_items[0][price]") ?? ""),
        item("usage", form.get("line_items[1][price]") ?? ""),
        ...(form.get("line_items[2][price]") ? [item("agent", form.get("line_items[2][price]")!)] : []),
      ],
    },
  };
  subscriptions.set(id, subscription);
  return subscription;
}

function update(subscription: Subscription, form: URLSearchParams) {
  for (const index of [0, 1, 2]) {
    const to = form.get(`items[${index}][price]`);
    if (!to) continue;
    const item = subscription.items.data.find((held) => held.id === form.get(`items[${index}][id]`));
    if (item) item.price.id = to;
    // A price without an item is one the subscription takes on.
    else if (!form.get(`items[${index}][id]`)) {
      const period = subscription.items.data[0]!;
      subscription.items.data.push({
        id: `si_${subscription.id}_${index}`,
        price: { id: to },
        current_period_start: period.current_period_start,
        current_period_end: period.current_period_end,
      });
    }
  }
  const cancel = form.get("cancel_at_period_end");
  if (cancel !== null) {
    subscription.cancel_at_period_end = cancel === "true";
    subscription.cancel_at = cancel === "true" ? subscription.items.data[0]!.current_period_end : null;
  }
  if (form.get("trial_end") === "now") {
    subscription.status = "active";
    subscription.trial_end = now();
    for (const item of subscription.items.data) {
      item.current_period_start = now();
      item.current_period_end = now() + 30 * DAY;
    }
  }
}

function read(request: { on: (event: string, listener: (chunk?: Buffer) => void) => void }): Promise<string> {
  return new Promise((resolve) => {
    let body = "";
    request.on("data", (chunk) => (body += chunk!.toString()));
    request.on("end", () => resolve(body));
  });
}

createServer((request, response) => {
  void (async () => {
    const url = new URL(request.url ?? "/", `http://127.0.0.1:${port}`);
    const path = url.pathname;
    const body = request.method === "POST" ? await read(request) : "";
    const form = new URLSearchParams(body);
    if (path === "/health") return response.end("ok");

    if (path === "/control/events") return json(response, 200, events);
    if (path === "/control/cancelled") return json(response, 200, cancelled);
    if (path === "/control/subscription" && request.method === "POST") {
      const { org, ...patch } = JSON.parse(body) as { org: string } & Partial<Subscription>;
      const subscription = [...subscriptions.values()].reverse().find((held) => held.metadata.org_id === org);
      if (!subscription) return refuse(response, 404, "resource_missing", "no subscription for that organization");
      Object.assign(subscription, patch);
      const ended = ["canceled", "incomplete_expired"].includes(subscription.status);
      await notify(ended ? "customer.subscription.deleted" : "customer.subscription.updated", {
        id: subscription.id,
      });
      return json(response, 200, subscription);
    }

    const checkout = /^\/checkout\/(cs_e2e_\d+)$/.exec(path);
    if (checkout) {
      const session = sessions.get(checkout[1]!);
      if (!session) return refuse(response, 404, "resource_missing", "no such session");
      const subscription = subscribe(session);
      await notify("checkout.session.completed", {
        id: session.id,
        client_reference_id: subscription.metadata.org_id,
        customer: subscription.customer,
        subscription: subscription.id,
      });
      return response.writeHead(303, { location: session.form.get("success_url") ?? "/" }).end();
    }
    if (path === "/portal") {
      return response
        .writeHead(200, { "content-type": "text/html" })
        .end("<!doctype html><title>Billing portal</title><h1>Billing portal</h1>");
    }

    const priced = /^\/v1\/prices\/(\w+)$/.exec(path);
    if (priced) {
      const found = price(priced[1]!, url.search.includes("expand"));
      return found ? json(response, 200, found) : refuse(response, 404, "resource_missing", "No such price");
    }
    const meter = /^\/v1\/billing\/meters\/(\w+)(\/event_summaries)?$/.exec(path);
    if (meter && !METERS[meter[1]!]) return refuse(response, 404, "resource_missing", "No such meter");
    if (meter && !meter[2]) {
      return json(response, 200, {
        id: meter[1],
        status: "active",
        event_name: METERS[meter[1]!],
        default_aggregation: { formula: "sum" },
        customer_mapping: { type: "by_id", event_payload_key: "stripe_customer_id" },
        value_settings: { event_payload_key: "value" },
      });
    }
    if (meter) {
      const from = Number(url.searchParams.get("start_time"));
      const to = Number(url.searchParams.get("end_time"));
      const total = events
        .filter(
          (event) =>
            event["payload[stripe_customer_id]"] === url.searchParams.get("customer") &&
            event.event_name === METERS[meter[1]!] &&
            Number(event.timestamp) >= from &&
            Number(event.timestamp) < to,
        )
        .reduce((sum, event) => sum + Number(event["payload[value]"]), 0);
      return json(response, 200, {
        object: "list",
        data: total > 0 ? [{ aggregated_value: total, start_time: from, end_time: to }] : [],
      });
    }
    if (path === "/v1/checkout/sessions" && request.method === "POST") {
      const id = `cs_e2e_${next++}`;
      sessions.set(id, { id, form });
      return json(response, 200, { id, url: `http://127.0.0.1:${port}/checkout/${id}` });
    }
    if (path === "/v1/billing_portal/sessions" && request.method === "POST") {
      return json(response, 200, { id: "bps_e2e", url: `http://127.0.0.1:${port}/portal` });
    }
    const held = /^\/v1\/subscriptions\/(\w+)$/.exec(path);
    if (held) {
      const subscription = subscriptions.get(held[1]!);
      if (!subscription) return refuse(response, 404, "resource_missing", "No such subscription");
      if (request.method === "POST") update(subscription, form);
      if (request.method === "DELETE") {
        subscription.status = "canceled";
        cancelled.push(subscription.id);
      }
      return json(response, 200, subscription);
    }
    if (path === "/v1/billing/meter_events" && request.method === "POST") {
      const identifier = form.get("identifier") ?? "";
      // What Stripe answers to an identifier it holds is not documented;
      // the control plane must not depend on it.
      if (identifiers.has(identifier)) return refuse(response, 400, "invalid_request", "Invalid request");
      identifiers.add(identifier);
      events.push(Object.fromEntries(form));
      return json(response, 200, { object: "billing.meter_event", identifier });
    }
    return refuse(response, 404, "resource_missing", `nothing at ${path}`);
  })().catch((error: Error) => {
    if (!response.headersSent) response.writeHead(500);
    response.end(error.message);
  });
}).listen(port, "127.0.0.1");
