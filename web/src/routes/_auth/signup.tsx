import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { FieldGroup } from "#/components/ui/field";
import { ProviderButtons } from "#/components/app/providers";
import { useServerMeta } from "#/lib/meta";
import { landing, remember } from "#/lib/session";

export const Route = createFileRoute("/_auth/signup")({
  validateSearch: z.object({ redirect: z.string().optional(), invitation: z.string().optional() }),
  head: () => ({ meta: [{ title: "Create an account · ferricheck" }] }),
  component: Signup,
});

const schema = z.object({
  name: z.string().trim().min(1, "Enter your name"),
  email: z.email("Enter a valid email"),
  password: z.string().min(10, "Use at least 10 characters"),
});

function Signup() {
  const { redirect, invitation } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const meta = useServerMeta();
  const [error, setError] = useState<string>();
  // An invitation names the address it went to, which is the only one that
  // may accept it, so the person is not asked to type it again.
  const invited = useQuery({
    queryKey: ["invitation", invitation],
    queryFn: () => unwrap(api.GET("/api/v1/invitations/lookup", { params: { query: { token: invitation! } } })),
    enabled: Boolean(invitation),
    retry: false,
    staleTime: Infinity,
  });
  const form = useAppForm({
    defaultValues: { name: "", email: "", password: "" },
    listeners: { onChange: retireServerError },
    validators: { onSubmit: schema },
    onSubmit: async ({ value }) => {
      setError(undefined);
      clearServerErrors(form);
      try {
        const me = await unwrap(
          api.POST("/api/v1/auth/signup", {
            body: { ...value, invitation: invitation ?? null },
          }),
        );
        remember(queryClient, me);
        const [project] = invited.data?.projects ?? [];
        const org = me.organizations[0];
        if (invitation && org && project && invited.data?.projects.length === 1) {
          await navigate({ to: "/$org/$project", params: { org: org.slug, project: project.slug } });
        } else {
          // Without an invitation the account belongs to no organization yet.
          await navigate({ to: invitation ? landing(me, redirect) : "/onboarding" });
        }
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const address = invited.data?.email;
  useEffect(() => {
    if (address) form.setFieldValue("email", address);
  }, [address, form]);
  if (meta.signup === "invite" && !meta.needsSetup && !invitation) {
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader
          title="Sign-ups are by invitation only"
          description="Ask an administrator to invite you, then open the link from your invitation to create an account."
        />
        <InlineAlert tone="info" title="Invitation required">
          New accounts on this server require an invitation link. If you already have an account, sign in below.
        </InlineAlert>
        <Button className="w-full" asChild>
          <Link to="/login" search={{ redirect }}>
            Sign in
          </Link>
        </Button>
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader
        title={
          invitation
            ? invited.data
              ? `Join ${invited.data.organization}`
              : "Join your team"
            : "Start monitoring in minutes"
        }
        description={
          invitation
            ? "Create your account with the address the invitation was sent to."
            : meta.plans
              ? "Free for up to 10 checks. No credit card needed."
              : "Create your account to start monitoring."
        }
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          void form.handleSubmit();
        }}
      >
        <FieldGroup className="gap-5">
          {error && (
            <InlineAlert tone="bad" title="Couldn't create the account">
              {error}
            </InlineAlert>
          )}
          <ProviderButtons redirect={redirect} />
          <form.AppField name="name">
            {(field) => <field.TextField label="Name" autoComplete="name" placeholder="Ada Lovelace" autoFocus />}
          </form.AppField>
          <form.AppField name="email">
            {(field) => (
              <field.TextField
                label="Email"
                type="email"
                autoComplete="email"
                placeholder="you@company.com"
                readOnly={Boolean(address)}
                description={address ? "The address the invitation was sent to." : undefined}
              />
            )}
          </form.AppField>
          <form.AppField name="password">
            {(field) => (
              <field.PasswordField label="Password" autoComplete="new-password" description="At least 10 characters." />
            )}
          </form.AppField>
          <form.AppForm>
            <form.SubmitButton className="w-full">Create account</form.SubmitButton>
          </form.AppForm>
          {meta.edition === "cloud" && (
            <p className="text-center type-meta text-muted-foreground">
              By creating an account you agree to the{" "}
              <a
                href="https://ferricheck.com/terms"
                target="_blank"
                rel="noreferrer"
                className="text-foreground underline-offset-4 hover:underline"
              >
                Terms of Service
              </a>{" "}
              and{" "}
              <a
                href="https://ferricheck.com/privacy"
                target="_blank"
                rel="noreferrer"
                className="text-foreground underline-offset-4 hover:underline"
              >
                Privacy Policy
              </a>
              .
            </p>
          )}
        </FieldGroup>
      </form>
      <p className="text-center text-muted-foreground">
        Already have an account?{" "}
        <Link
          to="/login"
          search={{ redirect }}
          className="font-medium text-foreground underline-offset-4 hover:underline"
        >
          Sign in
        </Link>
      </p>
    </div>
  );
}
