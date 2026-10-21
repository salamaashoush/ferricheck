import { highlightCode } from "@lezer/highlight";
import type { ReactNode } from "react";
import { codeHighlighter, parserFor } from "#/components/app/code/languages";
import type { CodeLanguage } from "#/components/app/code/languages";

/** Past this size a preview is shown plain: parsing it would stall the page for text nobody reads whole. */
const LIMIT = 200_000;

/**
 * `code` as one array of highlighted spans per line, with the classes the
 * editor uses. The whole text is parsed at once, so a comment or string that
 * spans lines keeps its colour on each. Pure, so it renders on the server.
 */
export function highlightLines(code: string, language: CodeLanguage): ReactNode[][] {
  const parser = parserFor(language);
  if (!parser || code.length > LIMIT) return code.split("\n").map((line) => [line]);
  const lines: ReactNode[][] = [[]];
  let key = 0;
  highlightCode(
    code,
    parser.parse(code),
    codeHighlighter,
    (text, classes) => {
      const line = lines[lines.length - 1];
      line.push(
        classes ? (
          <span key={key++} className={classes}>
            {text}
          </span>
        ) : (
          text
        ),
      );
    },
    () => {
      lines.push([]);
    },
  );
  return lines;
}

/** `code` as highlighted spans, line breaks kept. */
export function highlight(code: string, language: CodeLanguage): ReactNode {
  if (language === "text") return code;
  return highlightLines(code, language).flatMap((line, i) => (i === 0 ? line : ["\n", ...line]));
}
