import type { ReactNode } from "react";
import { Hydrated } from "#/components/app/hydrated";

export function AuthHeader({ title, description }: { title: ReactNode; description?: ReactNode }) {
  return (
    <div className="flex flex-col gap-1.5">
      <h1 className="type-stat">{title}</h1>
      {description && <p className="text-balance text-muted-foreground">{description}</p>}
      <Hydrated />
    </div>
  );
}
