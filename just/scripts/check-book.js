import { basename, dirname, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = resolve("tmp/mdbook");
const files = new Set(new Bun.Glob("**/*").scanSync({ cwd: root, onlyFiles: true }));
const pages = new Map();
const parents = new Map();
const errors = [];

function isLocal(link) {
  return link && !/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(link);
}

// Use mdBook's hierarchy, independent of how chapters are arranged on disk.
let parent;
const toc = new HTMLRewriter()
  .on(".chapter > li > span > a[href]:not(.chapter-fold-toggle)", { element: el => { parent = el.getAttribute("href"); } })
  .on(".chapter > li > ol > li > span > a[href]:not(.chapter-fold-toggle)", { element: el => parents.set(el.getAttribute("href"), parent) });
await toc.transform(new Response(Bun.file(`${root}/toc.html`))).arrayBuffer();

for (const chapter of new Bun.Glob("**/*.md").scanSync("mdbook")) {
  if (basename(chapter) === "SUMMARY.md") continue;
  const page = chapter.replace(/(^|\/)README\.md$/, "$1index.md").replace(/\.md$/, ".html");
  if (!files.has(page)) {
    errors.push(`mdbook/${chapter}: missing from the built book; check mdbook/SUMMARY.md`);
    continue;
  }

  const ids = new Set();
  const links = [];
  const requirements = [];
  const parser = new HTMLRewriter()
    .on("[id]", { element: el => ids.add(el.getAttribute("id")) })
    .on("[href]", { element: el => links.push(el.getAttribute("href")) })
    .on("[src]", { element: el => links.push(el.getAttribute("src")) })
    .on("div.anchr-req", { element: el => requirements.push(el.getAttribute("id")) });
  // Only article links count, not the sidebar or chapter arrows.
  const base = pathToFileURL(`${root}/${page}`);
  parser.on("main a[href]", {
    element(el) {
      const link = el.getAttribute("href");
      if (!isLocal(link)) return;
      const target = relative(root, fileURLToPath(new URL(link, base)));
      if (parents.get(target) === page) parents.delete(target);
    },
  });
  const file = Bun.file(`${root}/${page}`);
  await parser.transform(new Response(file)).arrayBuffer();
  pages.set(page, { ids, links });

  if (dirname(chapter) === "adr" && basename(chapter) !== "README.md") {
    const source = await Bun.file(`mdbook/${chapter}`).text();
    const decisions = source.split(/^## /m).slice(1);
    const expected = decisions.map(section => section.match(/^[^\n]+\n\s*#### `(adr-\d{4})`[ \t]*\n/)?.[1]);
    if (!expected.length || expected.length !== requirements.length ||
        expected.some((id, i) => !id || id !== requirements[i])) {
      errors.push(`mdbook/${chapter}: expected one matching anchr requirement per decision heading`);
    }
  }
}

for (const [child, guide] of parents) {
  errors.push(`${guide}: missing link to ${child}`);
}

for (const [page, { links }] of pages) {
  const base = pathToFileURL(`${root}/${page}`);
  for (const link of links) {
    if (!isLocal(link)) continue;
    const url = new URL(link, base);
    let target = relative(root, fileURLToPath(url));
    if (!files.has(target)) target = target ? `${target}/index.html` : "index.html";
    if (!files.has(target)) {
      errors.push(`${page}: broken link to ${link}`);
    } else if (url.hash && pages.has(target) && !pages.get(target).ids.has(decodeURIComponent(url.hash.slice(1)))) {
      errors.push(`${page}: unknown section in ${link}`);
    }
  }
}

if (errors.length) {
  console.error(errors.join("\n"));
  process.exit(1);
}
console.log(`Checked local links in ${pages.size} chapters`);
