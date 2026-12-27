import { expect, it } from 'vitest';
import * as ts from 'typescript';
// @ts-expect-error type error without @types/node package
import { readdirSync, readFileSync, statSync } from 'node:fs';

/** Find native title attributes on rendered HTML/SVG elements, excluding component props such as Sheet's title. */
function nativeTitles(name: string, text: string): string[] {
  const source = ts.createSourceFile(name, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const found: string[] = [];
  const visit = (node: ts.Node) => {
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      const tag = node.tagName.getText(source);
      if (/^[a-z]/.test(tag)) {
        for (const attr of node.attributes.properties) {
          if (ts.isJsxAttribute(attr) && attr.name.getText(source) === 'title') {
            found.push(`${name}:${source.getLineAndCharacterOfPosition(attr.getStart(source)).line + 1}`);
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

function files(dir: URL, prefix = ''): { name: string; text: string }[] {
  return readdirSync(dir).flatMap((entry: string): { name: string; text: string }[] => {
    const url = new URL(entry, dir);
    if (statSync(url).isDirectory()) return files(new URL(`${entry}/`, dir), `${prefix}${entry}/`);
    return /\.tsx$/.test(entry) && !/\.test\.tsx$/.test(entry)
      ? [{ name: `${prefix}${entry}`, text: readFileSync(url, 'utf8') as string }]
      : [];
  });
}

it('uses custom tooltips instead of native title attributes on app elements', () => {
  expect(nativeTitles('sample.tsx', '<><button title="native"/><Sheet title="Heading"/></>')).toEqual(['sample.tsx:1']);
  expect(files(new URL('../', import.meta.url)).flatMap((file) => nativeTitles(file.name, file.text))).toEqual([]);
});
