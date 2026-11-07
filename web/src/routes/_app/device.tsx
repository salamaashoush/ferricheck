import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { AuthFrame } from "#/components/app/auth-frame";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";

export const Route = createFileRoute("/_app/device")({
  validateSearch: z.object({ code: z.string().optional() }),
  head: () => ({ meta: [{ title: "Sign in a device · ferricheck" }] }),
  component: Device,
});

/** Where a device sign-in starts: the person types the code the CLI shows
 * (or follows the link that carries it), then answers the consent screen. */
function Device() {
  const { code: given } = Route.useSearch();
  const navigate = useNavigate();
  const [code, setCode] = useState(given ?? "");
  const lookup = useMutation({
    mutationFn: () => unwrap(api.POST("/api/v1/oauth/device/lookup", { body: { userCode: code } })),
    onSuccess: (found) => void navigate({ to: "/authorize", search: { request: found.request } }),
  });
  const onField = lookup.error instanceof ApiError && lookup.error.field === "userCode";
  return (
    <AuthFrame wide>
      <form
        className="flex flex-col gap-6"
        onSubmit={(event) => {
          event.preventDefault();
          lookup.mutate();
        }}
      >
        <AuthHeader
          title="Sign in a device"
          description="Enter the code your terminal shows. Next you pick the organization and what it may do."
        />
        {lookup.error && !onField && (
          <InlineAlert tone="bad" title="Code not checked">
            {errorMessage(lookup.error)}
          </InlineAlert>
        )}
        <Field data-invalid={onField || undefined}>
          <FieldLabel htmlFor="user-code">Code</FieldLabel>
          <Input
            id="user-code"
            value={code}
            onChange={(event) => setCode(event.target.value.toUpperCase())}
            placeholder="BCDF-GHJK"
            autoComplete="off"
            spellCheck={false}
            autoCapitalize="characters"
            className="font-mono tracking-widest"
            aria-invalid={onField || undefined}
            autoFocus
          />
          {onField ? (
            <FieldError>{errorMessage(lookup.error)}</FieldError>
          ) : (
            <FieldDescription>Eight letters, as the terminal shows them.</FieldDescription>
          )}
        </Field>
        <Button type="submit" disabled={lookup.isPending || lookup.isSuccess || code.trim() === ""}>
          {lookup.isPending && <Spinner />}
          Continue to sign in
        </Button>
      </form>
    </AuthFrame>
  );
}
