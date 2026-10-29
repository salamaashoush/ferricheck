// The `check` global of every browser check, plain script and test file
// alike. The runner writes it beside the script as a ferridriver extension,
// after a `ferricheckRun` constant describing the run. What it records
// travels as annotations on the running test, which the runner reads off
// ferridriver's stream.

const MAX_RECORDS = 100;
const MAX_NAME = 100;
const MAX_NOTE = 1000;
const MAX_UNIT = 20;

let current;

defineFixtures({
  ferricheckCheck: [
    async ({ context }, use) => {
      current = { context, metrics: new Set(), notes: new Set() };
      try {
        await use(undefined);
      } finally {
        current = undefined;
      }
    },
    { auto: true },
  ],
});

function running(method) {
  if (!current) {
    throw new Error(`check.${method}() can only be called while the check runs`);
  }
  return current;
}

function recordName(method, name) {
  if (typeof name !== 'string' || name.trim() === '' || name.length > MAX_NAME) {
    throw new TypeError(`check.${method}(): the name must be a non-empty string of at most ${MAX_NAME} characters`);
  }
  return name.trim();
}

function record(method, seen, name) {
  if (!seen.has(name) && seen.size >= MAX_RECORDS) {
    throw new RangeError(`check.${method}(): a run records at most ${MAX_RECORDS} different names`);
  }
  seen.add(name);
}

// `example.com` and its port; `*.example.com` its subdomains, not itself.
function hostPattern(host) {
  if (typeof host !== 'string' || !/^(\*\.)?[a-z0-9-]+(\.[a-z0-9-]+)*$/i.test(host.trim())) {
    throw new TypeError(`check.setHeaders(): "${host}" is not a host name such as api.example.com or *.example.com`);
  }
  const trimmed = host.trim().toLowerCase();
  const wildcard = trimmed.startsWith('*.');
  const name = (wildcard ? trimmed.slice(2) : trimmed).replace(/\./g, '\\.');
  return new RegExp(`^https?://${wildcard ? '([a-z0-9-]+\\.)+' : ''}${name}(:\\d+)?(/|$)`, 'i');
}

globalThis.check = Object.freeze({
  run: Object.freeze({ ...ferricheckRun }),

  metric(name, value, options = {}) {
    const state = running('metric');
    const metric = recordName('metric', name);
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new TypeError(`check.metric("${metric}"): the value must be a finite number`);
    }
    const unit = options?.unit;
    if (unit !== undefined && (typeof unit !== 'string' || unit.trim() === '' || unit.length > MAX_UNIT)) {
      throw new TypeError(`check.metric("${metric}"): the unit must be a short string such as "ms"`);
    }
    record('metric', state.metrics, metric);
    ferridriver.test.info().annotate('ferricheck.metric', JSON.stringify({ name: metric, value, unit }));
  },

  note(name, value) {
    const state = running('note');
    const note = recordName('note', name);
    const text = String(value);
    if (text.length > MAX_NOTE) {
      throw new RangeError(`check.note("${note}"): the value is longer than ${MAX_NOTE} characters`);
    }
    record('note', state.notes, note);
    ferridriver.test.info().annotate('ferricheck.note', JSON.stringify({ name: note, value: text }));
  },

  async setHeaders(headers, options) {
    const state = running('setHeaders');
    const hosts = options?.hosts;
    if (!Array.isArray(hosts) || hosts.length === 0) {
      throw new TypeError(
        'check.setHeaders(): name the hosts that receive the headers, e.g. { hosts: ["api.example.com"] }; ' +
          'context.setExtraHTTPHeaders() sends headers to every host',
      );
    }
    const patterns = hosts.map(hostPattern);
    const added = {};
    for (const [key, value] of Object.entries(headers ?? {})) {
      added[key.toLowerCase()] = String(value);
    }
    await state.context.route(
      (url) => patterns.some((pattern) => pattern.test(url.toString())),
      (route) => route.fallback({ headers: { ...route.request().headers(), ...added } }),
    );
  },
});
