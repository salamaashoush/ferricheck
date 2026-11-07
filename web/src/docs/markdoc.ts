import Markdoc from "@markdoc/markdoc";
import type { Config, Node } from "@markdoc/markdoc";
import { textOf } from "./shared";
import { FENCE_LANGUAGES, VALUES } from "./values";

const { Tag } = Markdoc;

/** A heading's anchor: its words, lower case, joined by hyphens. */
export function anchorOf(text: string): string {
  return text
    .toLowerCase()
    .replace(/[`'"’]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
}

/**
 * The tags and nodes a page may use. Each renders as a component of the
 * design system (`components/app/docs/render.tsx`); anything else is a
 * validation error at build, with its file and line.
 */
export const config: Config = {
  tags: {
    callout: {
      render: "Callout",
      description: "A note beside the text: `note` for help, `warn` for what can go wrong.",
      attributes: {
        tone: { type: String, default: "note", matches: ["note", "warn"] },
        title: { type: String },
      },
    },
    tabs: {
      render: "Tabs",
      children: ["tag"],
      validate(node: Node) {
        const bad = node.children.filter((child) => child.type !== "tag" || child.tag !== "tab");
        return bad.length > 0 ? [{ id: "tabs-children", level: "critical", message: "tabs holds only tab tags" }] : [];
      },
    },
    tab: {
      render: "Tab",
      attributes: { label: { type: String, required: true } },
    },
    app: {
      render: "AppLink",
      description: "A link into the product, its organization and project the reader's: /[org]/[project]/checks/new.",
      attributes: { path: { type: String, required: true } },
      validate(node: Node) {
        const path = String(node.attributes.path);
        const bad = !path.startsWith("/") || /\[(?!org\]|project\])[^\]]*\]/.test(path);
        return bad
          ? [
              {
                id: "app-path",
                level: "critical",
                message: `${path} is not a path of the app; use [org] and [project]`,
              },
            ]
          : [];
      },
    },
    var: {
      render: "Var",
      selfClosing: true,
      attributes: { primary: { type: String, required: true, matches: [...VALUES] } },
    },
  },
  nodes: {
    heading: {
      children: ["inline"],
      attributes: { id: { type: String }, level: { type: Number, required: true } },
      validate(node: Node) {
        return node.attributes.level === 1
          ? [{ id: "heading-level", level: "critical", message: "the page's title is its front matter; start at ##" }]
          : [];
      },
      transform(node, config) {
        const attributes = node.transformAttributes(config);
        const children = node.transformChildren(config);
        const id = (attributes.id as string | undefined) ?? anchorOf(children.map(textOf).join(""));
        return new Tag("Heading", { id, level: node.attributes.level }, children);
      },
    },
    fence: {
      attributes: { language: { type: String }, content: { type: String } },
      validate(node: Node) {
        const language = node.attributes.language as string | undefined;
        return language && !(language in FENCE_LANGUAGES)
          ? [{ id: "fence-language", level: "error", message: `no highlighter for ${language}` }]
          : [];
      },
      transform(node, config) {
        const language = FENCE_LANGUAGES[(node.attributes.language as string | undefined) ?? "text"] ?? "text";
        return new Tag("Fence", { language }, node.transformChildren(config));
      },
    },
    code: {
      attributes: { content: { type: String } },
      validate(node: Node) {
        // Inline code is literal: a tag in it would reach the reader as its source.
        return String(node.attributes.content).includes("{%")
          ? [{ id: "code-tag", level: "critical", message: "inline code cannot hold a tag; use a fence" }]
          : [];
      },
      transform(node) {
        return new Tag("Code", {}, [node.attributes.content as string]);
      },
    },
    link: {
      attributes: { href: { type: String, required: true }, title: { type: String } },
      validate(node: Node) {
        return String(node.attributes.href).includes("{%")
          ? [{ id: "link-tag", level: "critical", message: "a link's address cannot hold a tag" }]
          : [];
      },
      transform(node, config) {
        return new Tag("Link", { href: node.attributes.href }, node.transformChildren(config));
      },
    },
  },
};
