# Lean 4 workflow

Linked from `../SKILL.md`. Full detail for view modules, soundness, and exit codes.

## Outputs

One run elaborates `FILE.lean` once and writes up to four files into `--out`:

- `lemmas.mmd`: theorem dependency `flowchart TD`, capped at 60 nodes. Each lemma leads with its docstring summary above its short name; legend notes `Arrows mean uses`. Solid edges cross compiler auxiliaries only. Dotted `via def` edges cross user definitions, opaques, or inductives. Thick edges trace shortest unproven paths.
- `proof.mmd`: proof tree `flowchart TD` when the theorem has tactic steps, capped at 40 blocks. Boxes omit binder preambles and translate standard case tags (`mp`, `mpr`, `inl`, `inr`, `zero`, `succ`, `nil`, `cons`, `true`, `false`) into plain English. Without `--tactics`, boxes show claims, new local assumptions, invoked lemmas, and outcomes (`Proven`, `Unproven gap (sorry)`, `Failing step`, `Open goal`, `Depends on unproven gap`) instead of raw tactic scripts.
- `report.md`: audit verdict, shortest unproven paths, full axiom list, untruncated hypotheses, goals, tactic scripts per block, lemma statements, and Lean diagnostics scoped to the target theorem.
- `facts.json`: versioned JSON (`format: 1`) from `scripts/lean/Extract.lean`.

## Write a Lean `--view`

For an operator who is not a Lean author, lead with plain-English `lemmas.mmd` and treat `proof.mmd` as optional drill-down. Put titles, claim summaries, group names, and branch descriptions in a `--view FILE` module:

- `title`: string, or `{ lemmas?: string, proof?: string }`.
- `lemma(info)`: plain-English string, `{ label, group?, hide? }`, `null` (hide a clean supporting lemma), or `undefined`.
- `group(info)`: plain-English subgraph title replacing raw module names, `null`, or `undefined`.
- `branch(info)`: plain-English string or `{ label, detail? }` for a proof-tree node. `info` carries stable `id` (`"root"`, `"root.0"`, ...), `goal`, `newHyps`, `tactics`, `lemmas`, `status`, `caseTag`, `rawCaseTag`, `depth`, `isRoot`, `isLeaf`, `times`. When `times > 1` folds branches with different goals, `info.goal` is `""` and `info.newHyps` is empty.
- `caseLabel(tag, info)`: plain-English edge label for a split branch, or `undefined`.

Soundness rules (violations exit 2):

- Never hide the target theorem, any node with `sorry` or a failing step, custom axioms, native computation nodes, or lemmas that depend on an unproven gap or axiom.
- Never change trust classes or turn an unproven branch green. Status classes, red or amber shapes, thick edges, and trust badges come from Lean facts only.
- When hiding a clean supporting lemma, the compiler bridges transitive dependency edges, preserves all axioms so `checkAxioms` agrees with `Lean.collectAxioms`, and records the hidden count in the legend and `report.md`. Say in the hand-off which supporting lemmas the view hides.

## Exit codes and trust boundary

- `0`: closed proof using at most `propext`, `Classical.choice`, and `Quot.sound`.
- `1`: audit finding (`sorry`, failing step in the target theorem, open goal, unchecked native code such as `native_decide` or `Lean.ofReduceBool`, or a custom axiom).
- `2`: invalid arguments, bad `--view` export or soundness violation, unsupported Lean pin, `module`-header file, missing or ambiguous theorem, or `checkAxioms` / `checkTree` invariant failure.
- `130` / `143`: `SIGINT` or `SIGTERM` stopped the run and wrote nothing.

Tactic extraction elaborates package code. Lean charts explain proofs; they do not replace a standalone build or axiom verification gate.