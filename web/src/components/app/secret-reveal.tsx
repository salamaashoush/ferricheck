import { Copy } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";

/** A credential shown once, right after it was created. */
export function SecretReveal({ title, value, hint }: { title: string; value: string; hint?: string }) {
  return (
    <Alert>
      <AlertTitle>{title}</AlertTitle>
      <AlertDescription className="flex flex-col gap-2">
        <span>{hint ?? "Copy it now; it is not shown again."}</span>
        <div className="flex items-center gap-2 rounded-md bg-muted p-2 font-mono text-xs text-foreground">
          <span className="flex-1 break-all">{value}</span>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Copy"
            onClick={() => void navigator.clipboard.writeText(value).then(() => toast.success("Copied"))}
          >
            <Copy />
          </Button>
        </div>
      </AlertDescription>
    </Alert>
  );
}
