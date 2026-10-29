import { withForm } from "#/components/app/form";
import { TlsFields } from "#/components/app/tls-fields";
import { AssertionRows, DNS_SOURCES, SSL_SOURCES, TCP_SOURCES } from "#/components/app/check-form/http-fields";
import { Errors } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { CheckValues } from "#/components/app/check-form/values";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldSet, FieldLegend } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const RECORD_TYPES: { value: CheckValues["dns"]["recordType"]; hint: string }[] = [
  { value: "A", hint: "IPv4 address" },
  { value: "AAAA", hint: "IPv6 address" },
  { value: "CNAME", hint: "Alias" },
  { value: "MX", hint: "Mail servers" },
  { value: "TXT", hint: "Text, SPF, verification" },
  { value: "NS", hint: "Name servers" },
  { value: "CAA", hint: "Who may issue certificates" },
  { value: "SOA", hint: "Zone authority" },
  { value: "SRV", hint: "Service location" },
];

export const DnsFields = withForm({
  defaultValues: defaults("", []),
  render: function DnsFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-4 @xl:grid-cols-[1fr_200px]">
          <form.AppField name="dns.name">
            {(field) => <field.TextField label="Name" placeholder="example.com" className="font-mono text-xs" />}
          </form.AppField>
          <form.Field name="dns.recordType">
            {(field) => (
              <Field>
                <FieldLabel>Record</FieldLabel>
                <Select
                  value={field.state.value}
                  onValueChange={(v) => field.handleChange(v as CheckValues["dns"]["recordType"])}
                >
                  <SelectTrigger aria-label="Record">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {RECORD_TYPES.map((type) => (
                      <SelectItem key={type.value} value={type.value}>
                        {type.value} <span className="text-faint">{type.hint}</span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
        </div>
        <form.AppField name="dns.nameserver">
          {(field) => (
            <field.TextField
              label="Ask"
              placeholder="The runner's resolver"
              className="font-mono text-xs"
              description="An IP address such as 1.1.1.1 to query one server directly, for example your authoritative one."
            />
          )}
        </form.AppField>
        <form.Field name="dns.assertions">
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">Assertions</FieldLegend>
              <FieldDescription>
                The check fails when any of these does not hold. Records are compared one per line, as{" "}
                <code>10 mail.example.com.</code> for MX.
              </FieldDescription>
              <AssertionRows assertions={field.state.value} onChange={field.handleChange} sources={DNS_SOURCES} />
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    );
  },
});

export const TcpFields = withForm({
  defaultValues: defaults("", []),
  render: function TcpFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-4 @xl:grid-cols-[1fr_140px]">
          <form.AppField name="tcp.host">
            {(field) => <field.TextField label="Host" placeholder="db.example.com" className="font-mono text-xs" />}
          </form.AppField>
          <form.AppField name="tcp.port">
            {(field) => <field.NumberField label="Port" min={1} max={65535} />}
          </form.AppField>
        </div>
        <form.AppField name="tcp.send">
          {(field) => (
            <field.TextField
              label="Send"
              placeholder="Nothing"
              className="font-mono text-xs"
              description={
                <>
                  Written once connected, such as <code>PING\r\n</code>. <code>\r</code>, <code>\n</code>,{" "}
                  <code>\t</code>, <code>\0</code> and <code>\xHH</code> stand for those bytes, and{" "}
                  <code>{"{{NAME}}"}</code> for a secret or variable.
                </>
              }
            />
          )}
        </form.AppField>
        <form.Field name="tcp.assertions">
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">Assertions</FieldLegend>
              <FieldDescription>
                The check passes once the connection opens; these add to that. An assertion on the response makes the
                runner read what the server sends, until it closes the connection or goes quiet.
              </FieldDescription>
              <AssertionRows assertions={field.state.value} onChange={field.handleChange} sources={TCP_SOURCES} />
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    );
  },
});

export const SslFields = withForm({
  defaultValues: defaults("", []),
  props: { secretNames: [] as readonly string[] },
  render: function SslFields({ form, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-4 @xl:grid-cols-[1fr_120px]">
          <form.AppField name="ssl.host">
            {(field) => <field.TextField label="Host" placeholder="example.com" className="font-mono text-xs" />}
          </form.AppField>
          <form.AppField name="ssl.port">
            {(field) => <field.NumberField label="Port" min={1} max={65535} />}
          </form.AppField>
        </div>
        <form.AppField name="ssl.serverName">
          {(field) => (
            <field.TextField
              label="Verify as"
              placeholder="The host"
              className="font-mono text-xs"
              description="The name the certificate must cover, when it differs from the host you connect to."
            />
          )}
        </form.AppField>
        <form.Field name="ssl.assertions">
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">Assertions</FieldLegend>
              <FieldDescription>
                A certificate that does not verify for the name always fails. These add to that.
              </FieldDescription>
              <AssertionRows assertions={field.state.value} onChange={field.handleChange} sources={SSL_SOURCES} />
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
        <form.Field name="ssl.tls">
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">Private CA and client certificate</FieldLegend>
              <FieldDescription>
                For a server signed by your company's CA, or one that asks for a client certificate. Left blank, a
                private location's own apply.
              </FieldDescription>
              <TlsFields
                id="ssl-tls"
                value={field.state.value}
                onChange={field.handleChange}
                secretNames={secretNames}
                invalid={field.state.meta.errors.length > 0}
              />
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    );
  },
});
