import type { ReactNode } from "react";
import { Disclosure } from "#/components/app/disclosure";
import { InlineText } from "#/components/app/docs/inline";
import type { Schema } from "#/docs/shared";

type Defs = Record<string, Schema>;

/** `schema` with its `$ref` followed, and the name it was reached by. */
function resolve(schema: Schema, defs: Defs): { schema: Schema; name?: string } {
  if (!schema.$ref) return { schema };
  const name = schema.$ref.split("/").at(-1)!;
  const target = defs[name] ?? {};
  // A $ref beside a description (OpenAPI 3.1) keeps the description.
  return { schema: { ...target, ...(schema.description ? { description: schema.description } : {}) }, name };
}

const asList = (value: unknown) => (Array.isArray(value) ? (value as Schema[]) : []);

/** Properties of an object schema, `allOf` members merged, and the `oneOf` it carries, if any. */
function shapeOf(
  schema: Schema,
  defs: Defs,
): { properties: [string, Schema][]; required: Set<string>; variants: Schema[] } {
  const properties: [string, Schema][] = [];
  const required = new Set<string>((schema.required as string[] | undefined) ?? []);
  let variants: Schema[] = [...asList(schema.oneOf), ...asList(schema.anyOf)].filter((v) => !isNull(v));
  for (const [name, property] of Object.entries((schema.properties as Record<string, Schema> | undefined) ?? {})) {
    properties.push([name, property]);
  }
  for (const member of asList(schema.allOf)) {
    const inner = shapeOf(resolve(member, defs).schema, defs);
    properties.push(...inner.properties);
    inner.required.forEach((name) => required.add(name));
    if (inner.variants.length) variants = inner.variants;
  }
  return { properties, required, variants };
}

function isNull(schema: Schema) {
  return schema.type === "null";
}

/** What a value is, in a few words: `string`, `integer or null`, `array of Check`, `map of string`. */
export function typeLabel(schema: Schema, defs: Defs): string {
  const { schema: resolved, name } = resolve(schema, defs);
  if (name && (resolved.properties || resolved.allOf || resolved.oneOf)) return name;
  const types = Array.isArray(resolved.type) ? resolved.type : resolved.type ? [resolved.type] : [];
  const nullable = types.includes("null") || asList(resolved.oneOf).some(isNull) || asList(resolved.anyOf).some(isNull);
  const main = types.filter((type) => type !== "null");
  let label: string;
  if (main[0] === "array" && resolved.items) label = `array of ${typeLabel(resolved.items as Schema, defs)}`;
  else if (main[0] === "object" && resolved.additionalProperties && typeof resolved.additionalProperties === "object")
    label = `map of ${typeLabel(resolved.additionalProperties as Schema, defs)}`;
  else if (main.length) label = main.join(" or ");
  else {
    const options = [...asList(resolved.oneOf), ...asList(resolved.anyOf)].filter((v) => !isNull(v));
    label = options.length === 1 ? typeLabel(options[0]!, defs) : (name ?? (options.length ? "one of several" : "any"));
  }
  if (resolved.format && main.length === 1 && main[0] !== "object") label += ` (${String(resolved.format)})`;
  return nullable ? `${label} or null` : label;
}

/** What a nested schema holds that a reader can open: an object's fields, an array's items', a map's values'. */
function nested(schema: Schema, defs: Defs, seen: string[]): { schema: Schema; name?: string } | undefined {
  const { schema: resolved, name } = resolve(schema, defs);
  if (name && seen.includes(name)) return undefined;
  const shape = shapeOf(resolved, defs);
  if (shape.properties.length || shape.variants.length) return { schema: resolved, name };
  const inner =
    (resolved.items as Schema | undefined) ??
    (typeof resolved.additionalProperties === "object" ? (resolved.additionalProperties as Schema) : undefined);
  const options = [...asList(resolved.oneOf), ...asList(resolved.anyOf)].filter((v) => !isNull(v));
  if (inner) return nested(inner, defs, name ? [...seen, name] : seen);
  if (options.length === 1) return nested(options[0]!, defs, name ? [...seen, name] : seen);
  return undefined;
}

/** A variant's name: its one-valued `kind` (`kind = "http"`), or its title. */
function variantLabel(variant: Schema, defs: Defs): string {
  const { schema, name } = resolve(variant, defs);
  for (const [key, property] of shapeOf(schema, defs).properties) {
    const values = resolve(property, defs).schema.enum;
    if (Array.isArray(values) && values.length === 1) return `${key} = ${JSON.stringify(values[0])}`;
  }
  return (schema.title as string | undefined) ?? name ?? "Variant";
}

function Field({
  name,
  schema,
  required,
  defs,
  seen,
  id,
}: {
  name: string;
  schema: Schema;
  required: boolean;
  defs: Defs;
  seen: string[];
  id?: string;
}) {
  const { schema: resolved } = resolve(schema, defs);
  const values = Array.isArray(resolved.enum) ? (resolved.enum as unknown[]).filter((v) => v !== null) : [];
  const inner = nested(schema, defs, seen);
  const count = inner ? shapeOf(inner.schema, defs) : undefined;
  return (
    <li id={id} className="flex scroll-mt-20 flex-col gap-1 border-b py-3 last:border-b-0">
      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
        <code className="font-mono type-meta font-medium text-foreground">{name}</code>
        <span className="font-mono type-meta text-faint">{typeLabel(schema, defs)}</span>
        {required && <span className="type-meta text-muted-foreground">Required</span>}
      </div>
      {resolved.description && (
        <p className="max-w-[72ch] type-prose text-muted-foreground">
          <InlineText text={String(resolved.description)} />
        </p>
      )}
      {values.length > 0 && (
        <p className="max-w-[72ch] type-meta text-muted-foreground">
          One of{" "}
          {values.map((value, i) => (
            <span key={String(value)}>
              {i > 0 && ", "}
              <code className="font-mono">{JSON.stringify(value)}</code>
            </span>
          ))}
          .
        </p>
      )}
      {resolved.default !== undefined && resolved.default !== null && (
        <p className="max-w-[72ch] type-meta text-muted-foreground">
          Default <code className="font-mono">{JSON.stringify(resolved.default)}</code>.
        </p>
      )}
      {inner && count && (
        <Disclosure
          className="mt-1"
          label={
            count.variants.length && !count.properties.length
              ? `Show its ${count.variants.length} shapes`
              : `Show ${count.properties.length} ${count.properties.length === 1 ? "property" : "properties"}`
          }
        >
          <div className="rounded-md border px-4">
            <SchemaFields schema={inner.schema} defs={defs} seen={inner.name ? [...seen, inner.name] : seen} />
          </div>
        </Disclosure>
      )}
    </li>
  );
}

/**
 * A schema's fields as a list: each name, its type, whether it is
 * required, what it is for and the values it takes; nested objects, the
 * items of arrays and the shapes of a `oneOf` open in place.
 */
export function SchemaFields({
  schema,
  defs,
  seen = [],
  anchor,
}: {
  schema: Schema;
  defs: Defs;
  seen?: string[];
  /** Gives each top-level field an anchor: `key-<name>`. */
  anchor?: (name: string) => string;
}): ReactNode {
  const { schema: resolved, name } = resolve(schema, defs);
  const trail = name ? [...seen, name] : seen;
  const shape = shapeOf(resolved, defs);
  const ordered = [
    ...shape.properties.filter(([key]) => shape.required.has(key)),
    ...shape.properties.filter(([key]) => !shape.required.has(key)),
  ];
  if (!ordered.length && !shape.variants.length) {
    const inner = nested(schema, defs, seen);
    if (inner) return <SchemaFields schema={inner.schema} defs={defs} seen={trail} anchor={anchor} />;
    return <p className="max-w-[72ch] py-3 type-meta text-muted-foreground">{typeLabel(schema, defs)}</p>;
  }
  return (
    <>
      {ordered.length > 0 && (
        <ul>
          {ordered.map(([key, property]) => (
            <Field
              key={key}
              id={anchor?.(key)}
              name={key}
              schema={property}
              required={shape.required.has(key)}
              defs={defs}
              seen={trail}
            />
          ))}
        </ul>
      )}
      {shape.variants.length > 0 && (
        <div className="flex flex-col gap-2 border-t py-3 first:border-t-0">
          <p className="max-w-[72ch] type-meta text-muted-foreground">And one of these shapes:</p>
          {shape.variants.map((variant, i) => (
            <Disclosure key={i} label={<code className="font-mono">{variantLabel(variant, defs)}</code>}>
              <div className="rounded-md border px-4">
                <SchemaFields schema={variant} defs={defs} seen={trail} />
              </div>
            </Disclosure>
          ))}
        </div>
      )}
    </>
  );
}

/** A JSON value shaped like `schema`, for an example request or response. */
export function exampleOf(schema: Schema, defs: Defs, depth = 0, seen: string[] = []): unknown {
  const { schema: resolved, name } = resolve(schema, defs);
  if (name && seen.includes(name)) return {};
  const trail = name ? [...seen, name] : seen;
  if (resolved.example !== undefined) return resolved.example;
  if (Array.isArray(resolved.enum)) return (resolved.enum as unknown[]).find((v) => v !== null) ?? null;
  if (resolved.default !== undefined && resolved.default !== null) return resolved.default;
  const options = [...asList(resolved.oneOf), ...asList(resolved.anyOf)].filter((v) => !isNull(v));
  const shape = shapeOf(resolved, defs);
  if (shape.properties.length || shape.variants.length) {
    if (depth > 3) return {};
    const value: Record<string, unknown> = {};
    const variant = shape.variants[0] ? shapeOf(resolve(shape.variants[0], defs).schema, defs) : undefined;
    for (const [key, property] of [...(variant?.properties ?? []), ...shape.properties]) {
      if (!shape.required.has(key) && !variant?.required.has(key)) continue;
      value[key] = exampleOf(property, defs, depth + 1, trail);
    }
    return value;
  }
  if (options.length) return exampleOf(options[0]!, defs, depth, trail);
  const types = Array.isArray(resolved.type) ? resolved.type : [resolved.type];
  const type = types.find((t) => t && t !== "null");
  switch (type) {
    case "string":
      return resolved.format === "uuid"
        ? "0192a3b4-0000-7000-8000-000000000000"
        : resolved.format === "date-time"
          ? "2026-11-07T10:00:00Z"
          : resolved.format === "uri"
            ? "https://example.com/"
            : "string";
    case "integer":
      return 0;
    case "number":
      return 0;
    case "boolean":
      return false;
    case "array":
      return depth > 3 ? [] : [exampleOf((resolved.items as Schema) ?? {}, defs, depth + 1, trail)];
    case "object":
      return {};
    default:
      return null;
  }
}
