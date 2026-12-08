import { useNavigate } from "@tanstack/react-router";
import { Fragment, useEffect, useState } from "react";
import { Modal } from "#/components/app/dialog";
import { Kbd, KbdGroup } from "#/components/ui/kbd";
import { entryPath, entryVisibleAt, sectionEntry } from "#/lib/navigation";
import type { SectionKey } from "#/lib/navigation";

const createListeners = new Set<() => void>();

/** Lets the Create menu open when its shortcut is pressed; returns the unsubscribe. */
export function onCreateShortcut(listener: () => void): () => void {
  createListeners.add(listener);
  return () => void createListeners.delete(listener);
}

/** Keys pressed here belong to what is being typed or chosen, never to a shortcut. */
function typing(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return Boolean(
    target.closest(
      'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="combobox"], [role="menu"], [role="listbox"], [role="dialog"], [role="alertdialog"]',
    ),
  );
}

const GO: Record<string, SectionKey> = {
  o: "home",
  c: "checks",
  r: "runs",
  l: "slos",
  i: "incidents",
  a: "alerts",
  d: "change-events",
  s: "suites",
  b: "sessions",
  ",": "settings",
};

function shortcutSheet(inProject: boolean): { keys: string[][]; what: string }[] {
  return [
    { keys: [["⌘", "K"]], what: "Find anything" },
    { keys: [["?"]], what: "Show these shortcuts" },
    {
      keys: [["g"], ["o"]],
      what: inProject ? "Go to Overview" : "Go to Projects",
    },
    { keys: [["g"], ["c"]], what: "Go to Checks" },
    { keys: [["g"], ["r"]], what: "Go to Runs" },
    ...(inProject ? [{ keys: [["g"], ["l"]], what: "Go to SLOs" }] : []),
    { keys: [["g"], ["i"]], what: "Go to Incidents" },
    { keys: [["g"], ["a"]], what: "Go to Alerts" },
    ...(inProject ? [{ keys: [["g"], ["d"]], what: "Go to Change events" }] : []),
    { keys: [["g"], ["s"]], what: "Go to Suites" },
    { keys: [["g"], ["b"]], what: "Go to Browser sessions" },
    { keys: [["g"], [","]], what: "Go to Settings" },
    { keys: [["c"]], what: "Open the Create menu" },
    { keys: [["/"]], what: "Search the list on the page" },
    { keys: [["↑", "↓"]], what: "Move between the rows of a table" },
  ];
}

/**
 * The app's single-key shortcuts and the sheet that lists them. A key
 * typed into a field, an editor, a menu or a dialog is left to it.
 */
export function Shortcuts({ org, project }: { org: string; project?: string }) {
  const navigate = useNavigate();
  const [sheet, setSheet] = useState(false);
  useEffect(() => {
    let leader = 0;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || typing(event.target)) return;
      if (document.querySelector('[role="dialog"], [role="alertdialog"], [role="menu"]')) return;
      const key = event.key;
      if (leader && Date.now() - leader < 1500 && GO[key]) {
        leader = 0;
        const entry = sectionEntry(GO[key]);
        if (!entryVisibleAt(entry, Boolean(project))) return;
        event.preventDefault();
        void navigate({ to: entryPath(entry, org, project) });
        return;
      }
      leader = 0;
      if (key === "g") leader = Date.now();
      else if (key === "?") {
        event.preventDefault();
        setSheet(true);
      } else if (key === "c") {
        event.preventDefault();
        for (const listener of createListeners) listener();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navigate, org, project]);
  const sheetItems = shortcutSheet(Boolean(project));
  return (
    <Modal open={sheet} onOpenChange={setSheet} title="Keyboard shortcuts" size="sm">
      <dl className="flex flex-col">
        {sheetItems.map((item) => (
          <div key={item.what} className="flex items-center justify-between gap-4 border-b py-2.5 last:border-b-0">
            <dt className="text-muted-foreground">{item.what}</dt>
            <dd>
              <KbdGroup>
                {item.keys.map((chord, index) => (
                  <Fragment key={chord.join("")}>
                    {index > 0 && <span className="type-meta text-faint">then</span>}
                    {chord.map((part) => (
                      <Kbd key={part}>{part}</Kbd>
                    ))}
                  </Fragment>
                ))}
              </KbdGroup>
            </dd>
          </div>
        ))}
      </dl>
    </Modal>
  );
}
