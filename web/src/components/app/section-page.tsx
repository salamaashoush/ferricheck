import type { ReactNode } from "react";
import { DetailTabs } from "#/components/app/detail-tabs";
import type { DetailTab } from "#/components/app/detail-tabs";
import { Page, PageHeader } from "#/components/app/page";
import { useGateRights } from "#/hooks/use-rights";
import { allowed, entryLabel, tabPath, tabsAt } from "#/lib/navigation";
import type { Entry } from "#/lib/navigation";

/**
 * A sidebar section whose page is routed tabs (Alerts, Variables): the
 * section's header, then the tabs `navigation.ts` declares for the level
 * the page is at and the person may read, over the active tab's panel.
 */
export function SectionPage({
  entry,
  org,
  project,
  description,
  children,
}: {
  entry: Entry;
  org: string;
  project: string | null;
  description: ReactNode;
  /** The layout route's `<Outlet />`. */
  children: ReactNode;
}) {
  const rights = useGateRights(org, project);
  const inProject = project !== null;
  const tabs = tabsAt(entry, inProject)
    .filter((tab) => allowed(tab.gate, rights))
    // Paths built from the declaration, which navigation.test.ts opens one by one.
    .map((tab): DetailTab => ({ label: tab.label, to: tabPath(entry, tab, org, project) as DetailTab["to"] }));
  return (
    <Page>
      <PageHeader title={entryLabel(entry, inProject)} description={description} />
      <DetailTabs label={entry.label} tabs={tabs}>
        {children}
      </DetailTabs>
    </Page>
  );
}
