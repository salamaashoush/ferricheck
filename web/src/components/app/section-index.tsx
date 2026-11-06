import { useEffect, useState } from "react";
import { cn } from "cn";

/**
 * The sections of a long page, kept in view beside it from `xl`: where you
 * are, and a jump to any other. The current one is the last whose heading
 * has scrolled past the top bar. A form's sections, or a docs page's
 * headings, where `level` 3 sits under the 2 before it.
 */
export function SectionIndex({
  sections,
  label = "Form sections",
  title,
}: {
  sections: { id: string; label: string; level?: number }[];
  label?: string;
  /** A heading over the list, for an index that is not obviously one. */
  title?: string;
}) {
  const [current, setCurrent] = useState(sections[0]?.id);
  const ids = sections.map((section) => section.id).join(" ");
  useEffect(() => {
    const onScroll = () => {
      let last = ids.split(" ")[0];
      for (const id of ids.split(" ")) {
        const top = document.getElementById(id)?.getBoundingClientRect().top;
        if (top !== undefined && top < 140) last = id;
      }
      // At the foot of the page the last sections cannot scroll up to the
      // top bar; the reader has reached the last one.
      const bottom = window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 2;
      if (bottom && window.scrollY > 0) last = ids.split(" ").at(-1) ?? last;
      setCurrent(last);
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, [ids]);
  return (
    <nav aria-label={label} className="hidden xl:block">
      <div className="sticky top-22">
        {title && <p className="mb-2 type-label text-faint">{title}</p>}
        <ol className="flex flex-col border-l">
          {sections.map((section) => (
            <li key={section.id}>
              <a
                href={`#${section.id}`}
                aria-current={current === section.id ? "location" : undefined}
                className={cn(
                  "-ml-px flex min-h-8 items-center border-l-2 py-1.5 leading-5 transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                  section.level === 3 ? "pl-6" : "pl-3",
                  current === section.id
                    ? "border-foreground font-medium text-foreground"
                    : "border-transparent text-muted-foreground hover:text-foreground",
                )}
              >
                {section.label}
              </a>
            </li>
          ))}
        </ol>
      </div>
    </nav>
  );
}
