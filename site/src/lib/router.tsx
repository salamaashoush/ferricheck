import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { AnchorHTMLAttributes, MouseEvent, ReactNode } from "react";

type RouterContextValue = {
  pathname: string;
  navigate: (to: string) => void;
};

const RouterContext = createContext<RouterContextValue>({
  pathname: "/",
  navigate: () => {},
});

function normalizePathname(raw: string): string {
  const clean = raw.replace(/\/+$/, "");
  return clean === "" ? "/" : clean;
}

export function RouterProvider({ children }: { children: ReactNode }) {
  const [pathname, setPathname] = useState<string>(() => normalizePathname(window.location.pathname));

  useEffect(() => {
    const onPopState = () => {
      setPathname(normalizePathname(window.location.pathname));
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const navigate = useCallback((to: string) => {
    const target = new URL(to, window.location.origin);
    const nextPath = normalizePathname(target.pathname);
    const currentPath = normalizePathname(window.location.pathname);

    if (nextPath !== currentPath || target.hash !== window.location.hash) {
      window.history.pushState(null, "", `${nextPath}${target.search}${target.hash}`);
      setPathname(nextPath);
    }

    if (target.hash) {
      const id = target.hash.slice(1);
      requestAnimationFrame(() => {
        document.getElementById(id)?.scrollIntoView();
      });
    } else {
      window.scrollTo({ top: 0, behavior: "auto" });
    }
  }, []);

  const value = useMemo(() => ({ pathname, navigate }), [pathname, navigate]);
  return <RouterContext.Provider value={value}>{children}</RouterContext.Provider>;
}

export function usePathname(): string {
  return useContext(RouterContext).pathname;
}

export function useNavigate(): (to: string) => void {
  return useContext(RouterContext).navigate;
}

export type LinkProps = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href"> & {
  to: string;
};

export function Link({ to, onClick, target, children, ...rest }: LinkProps) {
  const pathname = usePathname();
  const navigate = useNavigate();
  const current = normalizePathname(to.split("#")[0] || "/") === pathname;

  const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event);
    if (
      event.defaultPrevented ||
      event.button !== 0 ||
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey ||
      (target && target !== "_self")
    ) {
      return;
    }
    event.preventDefault();
    navigate(to);
  };

  return (
    <a href={to} target={target} aria-current={current ? "page" : undefined} onClick={handleClick} {...rest}>
      {children}
    </a>
  );
}
