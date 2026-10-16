import { useQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import { Button } from "#/components/ui/button";
import { FieldSeparator } from "#/components/ui/field";

const LABEL = { github: "GitHub", google: "Google" } as const;

/** "Continue with …" for each identity provider the server has configured. */
export function ProviderButtons({ redirect }: { redirect?: string }) {
  const providers = useQuery({
    queryKey: ["auth-providers"],
    queryFn: () => unwrap(api.GET("/api/v1/auth/providers")),
    staleTime: Infinity,
  });
  if (!providers.data?.length) return null;
  const query = redirect ? `?redirect=${encodeURIComponent(redirect)}` : "";
  return (
    <>
      <div className="flex flex-col gap-2">
        {providers.data.map((provider) => (
          <Button key={provider} variant="outline" className="w-full" asChild>
            {/* A full navigation: the provider's page is not part of this app. */}
            <a href={`/api/v1/auth/oauth/${provider}/start${query}`}>Continue with {LABEL[provider]}</a>
          </Button>
        ))}
      </div>
      <FieldSeparator>or</FieldSeparator>
    </>
  );
}
