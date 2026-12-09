/// <reference types="node" />
import { createServer } from "node:http";
import { SQL } from "bun";

// What the end-to-end stack's operator does on the control plane's host,
// for specs that need it: assigns an organization a plan, as the admin
// page and the load tool do, so a spec can hold more checks than the free
// plan's. `free` assigns none: the plan follows the subscription again.
//   DATABASE_URL=... bun scripts/operator.ts <port>
//   POST /plan {"org": "<slug>", "plan": "enterprise"}
// It also stands in for runners that have done browser work, which no spec
// can wait hours of: finished jobs on the control plane's public pool,
// which the meter counts like any other.
//   POST /browser-time {"org": "<slug>", "seconds": 5400}
// And it proves a domain an organization claims, as its DNS record would.
//   POST /domain {"org": "<slug>", "domain": "acme.example"}
// And it stands in for a check's runs from weeks past the detail term,
// which no spec can wait for: the hourly history recording leaves, an hour
// of a run a minute with one failure, for each of the organization's
// checks and their locations.
//   POST /history {"org": "<slug>", "hours": 3}

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/operator.ts <port>");
const database = process.env.DATABASE_URL ? new SQL(process.env.DATABASE_URL) : undefined;

type Request = { org: string; plan?: string; seconds?: number; domain?: string; hours?: number };

async function act(path: string, { org, plan, seconds, domain, hours }: Request, sql: SQL): Promise<number> {
  if (path === "/history") {
    const rows = await sql`
        INSERT INTO check_stats_hourly (check_id, location_id, hour, runs, failures, degraded, duration_sum, histogram)
        SELECT c.id, cl.location_id, date_trunc('hour', now() - interval '40 days') - make_interval(hours => n),
               60, 1, 0, 60 * 120, array_fill(0, ARRAY[7]) || 60 || array_fill(0, ARRAY[17])
        FROM organizations o JOIN checks c ON c.org_id = o.id JOIN check_locations cl ON cl.check_id = c.id,
             generate_series(0, ${(hours ?? 1) - 1}::int) AS n
        WHERE o.slug = ${org}`;
    return rows.count > 0 ? 204 : 404;
  }
  if (path === "/plan") {
    const rows = await sql`
        INSERT INTO organization_billing (org_id, assigned_plan)
        SELECT id, ${plan === "free" ? null : (plan ?? null)} FROM organizations WHERE slug = ${org}
        ON CONFLICT (org_id) DO UPDATE SET assigned_plan = EXCLUDED.assigned_plan`;
    return rows.count === 1 ? 204 : 404;
  }
  if (path === "/domain" && domain) {
    // Stands in for the DNS TXT record that proves a domain, which no
    // spec can publish.
    const rows = await sql`INSERT INTO org_domains (org_id, domain, token, verified_at)
                           SELECT id, ${domain}, 'e2e', now() FROM organizations WHERE slug = ${org}`;
    return rows.count === 1 ? 204 : 404;
  }
  if (path === "/browser-time") {
    // A minute a job, all just finished: a meter counts only the hours
    // inside a subscription, and a spec's began moments ago. One
    // transaction, so the finish the trigger stamps is the same now() the
    // lease was a minute before, however long the statements take.
    return sql.begin(async (tx) => browserTime(tx, org, seconds));
  }
  return 404;
}

async function browserTime(sql: SQL, org: string, seconds: number | undefined): Promise<number> {
  const rows = await sql`
      INSERT INTO jobs (org_id, project_id, location_id, kind, trigger, payload, status, resource, browser,
                        scheduled_at, leased_at)
      SELECT o.id, (SELECT p.id FROM projects p WHERE p.org_id = o.id ORDER BY p.created_at LIMIT 1),
             (SELECT l.id FROM locations l WHERE l.org_id IS NULL AND l.slug = 'local'),
             'trial', 'manual', '{}', 'leased', 'browser', 'chromium',
             now() - interval '1 minute', now() - interval '1 minute'
      FROM organizations o, generate_series(1, ${Math.ceil((seconds ?? 0) / 60)}::int)
      WHERE o.slug = ${org}
      RETURNING id`;
  if (rows.count === 0) return 404;
  const ids = (rows as { id: string }[]).map((row) => row.id);
  await sql`UPDATE jobs SET status = 'done' WHERE id = ANY(${sql.array(ids, "uuid")})`;
  return 204;
}

createServer((request, response) => {
  if (request.url === "/health") {
    response.end("ok");
    return;
  }
  if (request.method !== "POST") {
    response.writeHead(404).end();
    return;
  }
  let body = "";
  request.on("data", (chunk: Buffer) => (body += chunk.toString()));
  request.on("end", () => {
    if (!database) {
      response.writeHead(503).end("the stack names no database");
      return;
    }
    act(request.url ?? "", JSON.parse(body) as Request, database).then(
      (status) => response.writeHead(status).end(),
      (error: Error) => response.writeHead(500).end(error.message),
    );
  });
}).listen(port, "127.0.0.1");
