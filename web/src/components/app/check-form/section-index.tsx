import { useEffect, useState } from "react";
import { cn } from "cn";

/**
 * The sections of a long form, kept in view beside it from `xl`: where you
 * are, and a jump to any other. The current one is the last whose heading
 * has scrolled past the top bar.
 */
export function SectionIndex({ sections }: { sections: { id: string; label: string }[] }) {
  const [current, setCurrent] = useState(sections[0]?.id);
  const ids = sections.map((section) => section.id).join(" ");
  useEffect(() => {
    const onScroll = () => {
      let last = ids.split(" ")[0];
      for (const id of ids.split(" ")) {
        const top = document.getElementById(id)?.getBoundingClientRect().top;
        if (top !== undefined && top < 140) last = id;
      }
      setCurrent(last);
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, [ids]);
  return (
    <nav aria-label="Form sections" className="hidden xl:block">
      <ol className="sticky top-22 flex flex-col border-l">
        {sections.map((section) => (
          <li key={section.id}>
            <a
              href={`#${section.id}`}
              aria-current={current === section.id ? "location" : undefined}
              className={cn(
                "-ml-px flex h-8 items-center border-l-2 pl-3 transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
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
    </nav>
  );
}
