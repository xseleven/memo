// HTML -> Markdown conversion used by the editor's paste handler. When the
// user copies part of a web page (which the clipboard carries as HTML), this
// turns it into Markdown so formatting, lists, links, and `<img>` tags
// survive into the editor. Images keep their ORIGINAL remote `src` -- no
// download/mirror -- so `marked` renders them in preview later.
//
// `turndown` is pulled via the Deno-native `npm:` specifier and inlined into
// the single bundle by `deno bundle --platform=browser`, mirroring how
// `marked` is imported in markdown.ts (no remote script at runtime).
import TurndownService from "npm:turndown@7.2.0";

const service = new TurndownService({
  headingStyle: "atx", // `# Heading` instead of setext underlines
  codeBlockStyle: "fenced", // ``` fences instead of indented blocks
  bulletListMarker: "-",
  emDelimiter: "*",
  strongDelimiter: "**",
  linkStyle: "inlined",
});

/**
 * Convert a pasted HTML fragment to Markdown. Image tags become `![alt](src)`
 * with the original (remote) `src` preserved verbatim.
 */
export function htmlToMarkdown(html: string): string {
  return service.turndown(html);
}
