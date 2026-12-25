import {
  type CompletionContext,
  closeBrackets,
  closeCompletion,
  closeBracketsKeymap,
  autocompletion,
  completionKeymap,
} from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { SQLDialect, type SQLNamespace, sql } from "@codemirror/lang-sql";
import { HighlightStyle, bracketMatching, syntaxHighlighting } from "@codemirror/language";
import { type Diagnostic, setDiagnostics } from "@codemirror/lint";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import { EditorView, drawSelection, highlightActiveLine, keymap, lineNumbers, placeholder } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { type Ref, useEffect, useImperativeHandle, useRef } from "react";
import type { Catalog, Problem } from "@/lib/api";
import { quoteName } from "@/lib/format";

export interface EditorHandle {
  insert: (text: string) => void;
  replace: (text: string) => void;
  runnable: () => { sql: string; offset: number };
}

interface SqlEditorProps {
  initial: string;
  catalog: Catalog | null;
  problem: Problem | null;
  problemOffset: number;
  onChange: (sql: string) => void;
  onRun: () => void;
  ref: Ref<EditorHandle>;
}

const dialectWords = {
  keywords:
    "select distinct all from as join inner left right full outer cross on where group by having order asc desc nulls first last limit offset with and or not in is null between like ilike escape case when then else end cast try_cast explain analyze",
  types: "integer int bigint double real float text varchar string boolean bool",
};

const highlight = HighlightStyle.define([
  { tag: tags.keyword, color: "var(--rust)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--ochre)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--ochre)" },
  { tag: tags.comment, color: "var(--muted)", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "var(--slate)" },
]);

const theme = EditorView.theme({
  "&": { height: "100%", fontSize: "13.5px", backgroundColor: "var(--face)", color: "var(--ink)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "1.6" },
  ".cm-content": { padding: "8px 0", caretColor: "var(--ink)" },
  ".cm-cursor": { borderLeftColor: "var(--ink)", borderLeftWidth: "2px" },
  ".cm-gutters": { backgroundColor: "var(--cut)", color: "var(--muted)", border: "none", borderRight: "1px solid var(--line)", padding: "0 6px" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--cut) 60%, transparent)" },
  ".cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": {
    backgroundColor: "color-mix(in srgb, var(--rust) 26%, transparent)",
  },
  ".cm-placeholder": { color: "var(--muted)" },
  ".cm-tooltip": {
    zIndex: "30",
    backgroundColor: "var(--face)",
    color: "var(--ink)",
    border: "1px solid var(--line)",
    boxShadow: "0 6px 20px rgb(0 0 0 / 0.18)",
  },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { fontFamily: "var(--font-mono)" },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { backgroundColor: "var(--rust)", color: "var(--face)" },
});

function namespace(catalog: Catalog): SQLNamespace {
  return Object.fromEntries(
    catalog.tables.map((table) => [
      table.name.replaceAll(".", "\\."),
      {
        self: { label: table.name, apply: quoteName(table.name), type: "type" },
        children:
          table.error === undefined
            ? table.columns.map((column) => ({
                label: column.name,
                apply: quoteName(column.name),
                detail: column.type.toLowerCase(),
                type: "property",
              }))
            : [],
      },
    ]),
  );
}

function language(catalog: Catalog | null) {
  const functions = catalog?.functions.map((item) => item.name) ?? [];
  const dialect = SQLDialect.define({
    ...dialectWords,
    builtin: ["count", "sum", "avg", "min", "max", ...functions].join(" "),
    doubleDollarQuotedStrings: false,
    identifierQuotes: '"`',
  });
  const support = sql({ dialect, upperCaseKeywords: true, schema: catalog ? namespace(catalog) : [] });
  const columns = (catalog?.tables ?? []).flatMap((table) =>
    table.error === undefined ? table.columns.map((column) => ({ name: column.name, table: table.name })) : [],
  );
  const complete = dialect.language.data.of({
    autocomplete: (context: CompletionContext) => {
      const word = context.matchBefore(/\w+/);
      if (!word || context.state.sliceDoc(word.from - 1, word.from) === ".") return null;
      return {
        from: word.from,
        options: columns.map(({ name, table }) => ({
          label: name,
          apply: quoteName(name),
          detail: table,
          type: "property",
        })),
      };
    },
  });
  return [support, complete];
}

function diagnostics(problem: Problem | null, offset: number, length: number): Diagnostic[] {
  if (!problem?.place) return [];
  const from = Math.min(problem.place.from + offset, length);
  const to = Math.min(Math.max(problem.place.to + offset, from), length);
  const start = from === to ? Math.max(0, from - 1) : from;
  return [{ from: start, to, severity: "error", message: problem.message }];
}

export function SqlEditor({ initial, catalog, problem, problemOffset, onChange, onRun, ref }: SqlEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const languageSlot = useRef(new Compartment());
  const handlers = useRef({ onChange, onRun });
  const start = useRef(initial);

  useEffect(() => {
    handlers.current = { onChange, onRun };
  });

  useEffect(() => {
    if (!host.current) return;
    const run = (editor: EditorView) => {
      closeCompletion(editor);
      handlers.current.onRun();
      return true;
    };
    const editor = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: start.current,
        extensions: [
          lineNumbers(),
          history(),
          drawSelection(),
          highlightActiveLine(),
          bracketMatching(),
          closeBrackets(),
          autocompletion({ icons: false }),
          EditorView.lineWrapping,
          EditorView.focusChangeEffect.of((_, focused) => {
            if (!focused) queueMicrotask(() => view.current && closeCompletion(view.current));
            return null;
          }),
          EditorView.contentAttributes.of({ "aria-label": "SQL query" }),
          placeholder("SELECT ..."),
          syntaxHighlighting(highlight),
          theme,
          languageSlot.current.of([]),
          Prec.highest(keymap.of([{ key: "Mod-Enter", run }])),
          keymap.of([...closeBracketsKeymap, ...completionKeymap, ...historyKeymap, ...defaultKeymap]),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) handlers.current.onChange(update.state.doc.toString());
          }),
        ],
      }),
    });
    view.current = editor;
    return () => {
      start.current = editor.state.doc.toString();
      editor.destroy();
      view.current = null;
    };
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: languageSlot.current.reconfigure(language(catalog)) });
  }, [catalog]);

  useEffect(() => {
    const editor = view.current;
    if (!editor) return;
    editor.dispatch(setDiagnostics(editor.state, diagnostics(problem, problemOffset, editor.state.doc.length)));
  }, [problem, problemOffset]);

  useImperativeHandle(
    ref,
    () => ({
      insert: (text) => {
        const editor = view.current;
        if (!editor) return;
        editor.dispatch(editor.state.replaceSelection(text));
        editor.focus();
      },
      replace: (text) => {
        const editor = view.current;
        editor?.dispatch({
          changes: { from: 0, to: editor.state.doc.length, insert: text },
          selection: { anchor: text.length },
        });
      },
      runnable: () => {
        const state = view.current?.state;
        if (!state) return { sql: "", offset: 0 };
        const { from, to } = state.selection.main;
        const selected = state.sliceDoc(from, to);
        return selected.trim() ? { sql: selected, offset: from } : { sql: state.doc.toString(), offset: 0 };
      },
    }),
    [],
  );

  return <div ref={host} className="h-full min-h-0 overflow-hidden" />;
}
