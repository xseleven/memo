// Markdown renderer. `marked` is pulled via the Deno-native `npm:` specifier and
// inlined into the single bundle by `deno bundle --platform=browser`, so there
// are no remote scripts at runtime. Content is the user's own local notes
// (trusted), so no sanitization is applied.
//
// NOTE on "code splitting": `deno bundle` emits a single inlined file (loaded
// via a plain <script src>), so true multi-chunk splitting isn't possible
// without changing the build pipeline. What we CAN defer is marked's RUNTIME
// initialization: `setOptions` (and marked's first-parse tokenizer setup) is
// moved out of module load and runs lazily on the first preview. Edit mode is
// the default, so most memo windows never pay this cost at all — window-open
// stays on the titlebar+editor critical path only.
import { marked } from "npm:marked@12";

let initialized = false;
function ensureInit(): void {
  if (initialized) return;
  marked.setOptions({ gfm: true, breaks: true });
  initialized = true;
}

export function renderMarkdown(src: string): string {
  ensureInit();
  // async:false guarantees a synchronous string return (not a Promise).
  return marked.parse(src, { async: false }) as string;
}
