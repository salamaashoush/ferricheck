import { ArrowLeft } from "lucide-react";
import { useEffect, useMemo } from "react";
import { sitePages } from "#/components/content";
import { Landing } from "#/components/landing";
import { HOME_META, SITE_META } from "#/components/meta";
import { Section } from "#/components/parts";
import { Pricing } from "#/components/pricing";
import { ProductPage } from "#/components/product-page";
import { SiteShell } from "#/components/shell";
import { Button } from "#/components/ui/button";
import { Link, RouterProvider, usePathname } from "#/lib/router";
import { ThemeProvider } from "#/lib/theme";
import { APP_URL, SITE_URL } from "#/lib/urls";
import { PrivacyPage, SecurityPage, TermsPage } from "#/pages/legal";

function setMetaTag(selector: string, attribute: string, value: string) {
  const el = document.querySelector(selector);
  if (el) el.setAttribute(attribute, value);
}

function useDocumentHead(pathname: string) {
  useEffect(() => {
    const meta = SITE_META[pathname] ?? HOME_META;
    const canonical = `${SITE_URL}${pathname === "/" ? "/" : pathname}`;
    document.title = meta.metaTitle;
    setMetaTag('meta[name="description"]', "content", meta.description);
    setMetaTag('meta[property="og:title"]', "content", meta.metaTitle);
    setMetaTag('meta[property="og:description"]', "content", meta.description);
    setMetaTag('meta[property="og:url"]', "content", canonical);
    setMetaTag('meta[name="twitter:title"]', "content", meta.metaTitle);
    setMetaTag('meta[name="twitter:description"]', "content", meta.description);
    setMetaTag('link[rel="canonical"]', "href", canonical);
  }, [pathname]);
}

function NotFoundPage() {
  return (
    <Section className="border-b-0" labelledBy="not-found">
      <div className="site-pad flex max-w-2xl flex-col items-start gap-5 py-24 md:py-32">
        <p className="site-eyebrow">404</p>
        <h1 id="not-found" className="site-title">
          Page not found.
        </h1>
        <p className="site-lede">The address you opened does not exist on ferricheck.com.</p>
        <Button size="lg" asChild>
          <Link to="/">
            <ArrowLeft /> Back to home
          </Link>
        </Button>
      </div>
    </Section>
  );
}

function SiteRoutes() {
  const pathname = usePathname();
  useDocumentHead(pathname);

  const pages = useMemo(() => sitePages(APP_URL), []);

  if (pathname === "/") return <Landing origin={APP_URL} />;
  if (pathname === "/pricing") return <Pricing origin={APP_URL} />;
  if (pathname === "/terms") return <TermsPage origin={APP_URL} />;
  if (pathname === "/privacy") return <PrivacyPage origin={APP_URL} />;
  if (pathname === "/security") return <SecurityPage origin={APP_URL} />;

  const productPage = pages[pathname];
  if (productPage) return <ProductPage page={productPage} origin={APP_URL} />;

  return <NotFoundPage />;
}

export function App() {
  return (
    <ThemeProvider>
      <RouterProvider>
        <SiteShell>
          <SiteRoutes />
        </SiteShell>
      </RouterProvider>
    </ThemeProvider>
  );
}
