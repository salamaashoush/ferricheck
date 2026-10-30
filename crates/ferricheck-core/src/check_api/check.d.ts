/**
 * ferricheck's API for browser checks: the same global in a plain script and
 * in a test file. Secrets and variables are `process.env.NAME`; name a part
 * of the check with `test.step()`.
 */
interface FerricheckRun {
  /** The check this run belongs to; null when an unsaved definition is tried. */
  readonly checkId: string | null;
  /** 0 for the first attempt, then 1 for the check's first retry. */
  readonly attempt: number;
  /** Whether this is a try of the check rather than a scheduled or manual run. */
  readonly trial: boolean;
}

interface FerricheckCheck {
  /** Where and how this run happens. */
  readonly run: FerricheckRun;
  /**
   * Records a number on the run, shown on its page beside its steps, and kept
   * as the check's history. Recording a name again replaces its value. At most
   * 100 names a run. A check's metric budgets fail a run on a value outside
   * them.
   *
   * @example check.metric('search results', count)
   * @example check.metric('checkout', Date.now() - started, { unit: 'ms' })
   */
  metric(name: string, value: number, options?: { unit?: string }): void;
  /**
   * Records a short text on the run, shown on its page: the build that
   * answered, the server that served it. Recording a name again replaces it.
   *
   * @example check.note('build', await page.locator('meta[name=build]').getAttribute('content'))
   */
  note(name: string, value: string | number | boolean): void;
  /**
   * Sends `headers` with every later request to `hosts` and to no other host,
   * so a token meant for an API never reaches a third party the page loads.
   * `*.example.com` covers the subdomains of example.com.
   *
   * @example await check.setHeaders({ authorization: `Bearer ${process.env.API_TOKEN}` }, { hosts: ['api.example.com'] })
   */
  setHeaders(headers: Record<string, string>, options: { hosts: string[] }): Promise<void>;
}

declare const check: FerricheckCheck;
