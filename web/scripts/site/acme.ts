/// <reference types="node" />
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";

// The stand-in storefront the marketing screenshots' checks watch: a shop
// with a catalogue, a sign-in and a checkout, plus health endpoints, so the
// product's pages show runs of something that reads like a real service.
// `POST /__state` turns the payments outage and a slow API on and off.
//   bun scripts/site/acme.ts 4193

const port = Number(process.argv[2] ?? 4193);
const state = { outage: false, slow: false };

const PRODUCTS = [
  { id: "field-jacket", name: "Field jacket", price: 148, tone: "#3f4a3c" },
  { id: "canvas-tote", name: "Canvas tote", price: 42, tone: "#b08d57" },
  { id: "wool-beanie", name: "Wool beanie", price: 28, tone: "#7a3b2e" },
  { id: "trail-bottle", name: "Trail bottle", price: 24, tone: "#2f5d73" },
];

const STYLE = `
*{box-sizing:border-box}body{margin:0;font:15px/1.5 ui-sans-serif,system-ui,sans-serif;color:#1c1b19;background:#faf8f4}
header{display:flex;align-items:center;gap:24px;padding:16px 40px;border-bottom:1px solid #e6e1d8;background:#fff}
header a{color:inherit;text-decoration:none}header .brand{font-weight:700;letter-spacing:-.02em;font-size:18px}header nav{display:flex;gap:20px;margin-left:auto}
main{max-width:960px;margin:0 auto;padding:40px}h1{font-size:32px;letter-spacing:-.03em;margin:0 0 8px}p.lede{color:#6b665d;margin:0 0 32px}
.grid{display:grid;grid-template-columns:repeat(4,1fr);gap:20px}.card{background:#fff;border:1px solid #e6e1d8;border-radius:10px;overflow:hidden;color:inherit;text-decoration:none}
.swatch{height:140px}.card div.text{padding:12px 14px}.card b{display:block}.card span{color:#6b665d}
button,.button{display:inline-block;border:0;border-radius:8px;background:#1c1b19;color:#fff;font:inherit;font-weight:600;padding:10px 18px;cursor:pointer;text-decoration:none}
form{display:grid;gap:14px;max-width:360px}label{display:grid;gap:6px;font-weight:600}input{font:inherit;padding:9px 12px;border:1px solid #cfc9bd;border-radius:8px}
table{width:100%;border-collapse:collapse;margin-bottom:24px}td{padding:12px 0;border-bottom:1px solid #e6e1d8}td:last-child{text-align:right}
.error{background:#fdecea;border:1px solid #f3b8b1;color:#8c1d13;border-radius:8px;padding:12px 14px;margin-bottom:20px}
`;

const page = (title: string, body: string) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>${title} · Acme Outfitters</title><style>${STYLE}</style></head><body><header><a class="brand" href="/">Acme Outfitters</a><nav><a href="/">Shop</a><a href="/cart">Cart</a><a href="/login">Sign in</a></nav></header><main>${body}</main></body></html>`;

const home = () =>
  page(
    "Shop",
    `<h1>Gear for the long way round</h1><p class="lede">Free returns for 60 days.</p><div class="grid">${PRODUCTS.map(
      (product) =>
        `<a class="card" href="/products/${product.id}"><div class="swatch" style="background:${product.tone}"></div><div class="text"><b>${product.name}</b><span>$${product.price}</span></div></a>`,
    ).join("")}</div>`,
  );

function product(id: string) {
  const found = PRODUCTS.find((entry) => entry.id === id);
  return (
    found &&
    page(
      found.name,
      `<div style="display:grid;grid-template-columns:1fr 1fr;gap:40px"><div class="swatch" style="background:${found.tone};height:320px;border-radius:10px"></div><div><h1>${found.name}</h1><p class="lede">$${found.price}</p><form method="post" action="/cart"><button>Add to cart</button></form></div></div>`,
    )
  );
}

const cart = () =>
  page(
    "Cart",
    `<h1>Your cart</h1><table><tr><td>Field jacket</td><td>$148</td></tr><tr><td>Shipping</td><td>Free</td></tr><tr><td><b>Total</b></td><td><b>$148</b></td></tr></table><a class="button" href="/checkout">Checkout</a>`,
  );

const checkout = () =>
  page(
    "Checkout",
    state.outage
      ? `<h1>Checkout</h1><div class="error" role="alert">We could not reach the payment provider. Try again in a few minutes.</div>`
      : `<h1>Checkout</h1><form method="post" action="/checkout"><label>Email<input name="email" type="email" required></label><label>Card number<input name="card" inputmode="numeric" required></label><button>Pay $148</button></form>`,
  );

const login = () =>
  page(
    "Sign in",
    `<h1>Sign in</h1><form method="post" action="/login"><label>Email<input name="email" type="email" required></label><label>Password<input name="password" type="password" required></label><button>Sign in</button></form>`,
  );

function body(request: IncomingMessage) {
  return new Promise<string>((resolve) => {
    let text = "";
    request.on("data", (chunk: Buffer) => (text += chunk.toString()));
    request.on("end", () => resolve(text));
  });
}

const html = (response: ServerResponse, text: string, status = 200) =>
  response.writeHead(status, { "content-type": "text/html; charset=utf-8" }).end(text);
const json = (response: ServerResponse, value: unknown, status = 200) =>
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));

createServer(async (request, response) => {
  const { pathname } = new URL(request.url ?? "/", "http://shop");
  const post = request.method === "POST";
  if (pathname === "/__state") {
    if (post) Object.assign(state, JSON.parse(await body(request)));
    return json(response, state);
  }
  if (state.slow && pathname.startsWith("/api/")) await new Promise((resolve) => setTimeout(resolve, 900));
  if (pathname === "/api/health")
    return json(response, { status: "ok", version: "2026.11.2", database: "ok", queue: "ok" });
  if (pathname === "/api/products") return json(response, { products: PRODUCTS });
  if (pathname === "/api/payments/health")
    return state.outage
      ? json(response, { status: "unavailable", provider: "timeout" }, 503)
      : json(response, { status: "ok", provider: "ok" });
  if (pathname === "/") return html(response, home());
  if (pathname.startsWith("/products/")) {
    const found = product(pathname.split("/")[2] ?? "");
    return found ? html(response, found) : html(response, page("Not found", "<h1>Not found</h1>"), 404);
  }
  if (pathname === "/cart") return post ? response.writeHead(303, { location: "/cart" }).end() : html(response, cart());
  if (pathname === "/login")
    return html(
      response,
      post ? page("Account", `<h1>Your account</h1><p class="lede">Signed in as salama@example.com</p>`) : login(),
    );
  if (pathname === "/checkout")
    return html(
      response,
      post
        ? page("Order placed", `<h1>Thanks, your order is placed</h1><p class="lede">Order A-10482</p>`)
        : checkout(),
    );
  return html(response, page("Not found", "<h1>Not found</h1>"), 404);
}).listen(port, "::", () => console.log(`acme storefront on :${port}`));
