import { InlineAlert } from "#/components/app/inline-alert";
import { Badge } from "#/components/ui/badge";

export function ManagedByDeploy({ deployKey, what = "route" }: { deployKey: string; what?: string }) {
  return (
    <InlineAlert tone="warn" title="Managed by deploy">
      This {what} is defined in the project's deploy file as <code className="font-mono">{deployKey}</code>. The next
      deploy replaces anything changed here, so change it in the file instead.
    </InlineAlert>
  );
}

export function DeployBadge({ deployKey }: { deployKey: string }) {
  return (
    <Badge variant="outline" title={`Defined in the deploy file as ${deployKey}`}>
      Managed by deploy
    </Badge>
  );
}
