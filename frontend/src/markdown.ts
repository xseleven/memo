// Markdown renderer. `marked` is pulled via the Deno-native `npm:` specifier and
// inlined into the single bundle by `deno bundle --platform=browser`, so there
// are no remote scripts at runtime. Content is the user's own local notes
// (trusted), so no sanitization is applied.
import { marked } from "npm:marked@12";

marked.setOptions({
  gfm: true,
  breaks: true,
});

export function renderMarkdown(src: string): string {
  // async:false guarantees a synchronous string return (not a Promise).
  return marked.parse(src, { async: false }) as string;
}
