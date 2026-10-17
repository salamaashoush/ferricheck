import { CodeBlock } from "#/components/app/code-block";

/** A credential shown once, right after it was created. */
export function SecretReveal({ title, value, hint }: { title: string; value: string; hint?: string }) {
  return (
    <div role="status" className="rounded-lg border border-l-[3px] border-l-ok bg-card p-4">
      <div className="font-medium">{title}</div>
      <p className="text-muted-foreground">{hint ?? "Copy it now; it is not shown again."}</p>
      <CodeBlock className="mt-3" code={value} wrap label="Copy" />
    </div>
  );
}
