# Avconduit proofs

Proofs of the three algebraic identities that `crates/avconduit-relay`'s faster codec and
scrambler paths rest on:

* the AC lookup table's fill is the right table (`AC_LOOKUP`, built at compile time);
* scheme A's word chain is invertible, and its state update may be re-associated;
* the inverse DCT is separable, and a zero coefficient adds exactly nothing.

Pure Lean 4 core — **no Mathlib**, no `sorry`, no `admit`, no `native_decide`, no axioms
beyond Lean's (`propext`, `Quot.sound`). Every theorem is either general (with an
explicit hypothesis) or a closed finite computation decided by `decide`; the README says
which is which.

```console
$env:PATH = "$env:USERPROFILE\.elan\bin;$env:PATH"
cd proofs
lake build
```

```
✔ [2/10] Built Avconduit.Scramble (666ms)
✔ [4/10] Built Avconduit.Separable (666ms)
✔ [6/10] Built Avconduit.Table (711ms)
✔ [8/10] Built Avconduit (480ms)
Build completed successfully (10 jobs).
```

`lake env lean Axioms.lean` re-prints the axiom dependencies of the theorems: all of
them depend only on `[propext]`, `[propext, Quot.sound]`, or on nothing at all.

## Layout

| file | contents |
|---|---|
| `Avconduit/Table.lean` | codes, 16-bit windows, the fill, the lookup, prefix-freeness |
| `Avconduit/Scramble.lean` | scheme A's step and word chain over `Nat` |
| `Avconduit/Separable.lean` | finite sums over `Int`, the two passes, the zero-term facts |
| `Axioms.lean` | not part of the library; prints axiom usage (run manually) |

---

## 1. `Avconduit/Table.lean` — the AC lookup table

The code: `AC_LOOKUP[window]` (`tables.rs:286-292`) is built by `build_ac_lookup`
(`tables.rs:294-329`), which calls `fill_ac_code` (`tables.rs:331-351`) for every code,
writing the symbol into every window the code prefixes. `read_ac_symbol`
(`tables.rs:518-537`) then does one 16-bit peek. The justification is the comment at
`tables.rs:228-234`.

The model: a code is `{ val, len }` with `val` the LSB-first bit pattern that
`code_value` (`tables.rs:353-371`) computes; `Matches c w` is `w % 2 ^ c.len = c.val`,
i.e. the window's low `c.len` bits are the code's bits (bit 0 is first on the wire, as
`BitReader::peek` returns it); `Prefix a b` is `a.len ≤ b.len ∧ b.val % 2^a.len = a.val`;
`PrefixFree cs` says no two distinct members are prefixes of one another.

The structure itself does not constrain `len`: `Code.Wf` carries `val < 2 ^ len ∧ len ≤ 16`,
every toy code satisfies it (`dcLuma_wellFormed`, `acToy8_wellFormed`), and the 16-bit bound
is used exactly where it belongs — in `matches_mod_16`/`fill_mod_16`, to show the table may
be indexed by `w % 2^16`. `lookup_eq_some` is therefore true for codes of any length, which
is stronger than the code needs.

`fill cs w` reproduces `build_ac_lookup`: a code writes every window it prefixes, and a
later code in the list wins, exactly as `AC_CODES`, then `EOB_CODE`, then `ESC_CODE` are
filled. `lookup` is `fill`.

| theorem | statement | justifies | optimisation licensed |
|---|---|---|---|
| `fill_mem` | `fill cs w = some d → d ∈ cs` | `fill_ac_code`, `tables.rs:331-351` | the table only ever returns a documented symbol; no entry can be a symbol that is not in the table |
| `fill_matches` | `fill cs w = some d → Matches d w` | `tables.rs:228-234`, `515-517` | the bits after the code cannot change the answer — one peek is enough |
| `fill_none`, `fill_eq_none_iff` | `fill cs w = none ↔ ∀ d ∈ cs, ¬ Matches d w` | `KIND_NONE`, `tables.rs:251-252`; twelve-zero prefix, `tables.rs:515-517` | a window that is no code at any length is rejected, and nothing is accepted spuriously |
| `prefix_of_matches` | `a.len ≤ b.len → Matches a w → Matches b w → Prefix a b` | `tables.rs:296-298` ("no fill overwrites a different code's window") | the two codes that match one window must be prefix-related, which is what prefix-freeness forbids |
| `eq_of_matches` | `PrefixFree cs → a ∈ cs → b ∈ cs → Matches a w → Matches b w → a = b` |  | a window has at most one code, so the fill order cannot matter |
| **`lookup_eq_some`** | `PrefixFree cs → c ∈ cs → Matches c w → lookup cs w = some c` | `AC_LOOKUP`, `tables.rs:286-292`; `read_ac_symbol`, `tables.rs:518-537` | **one 16-bit peek replaces the per-length scan**: the lookup returns the code the window starts with |
| `lookup_length` | same, and `(lookup cs w).map Code.len = some c.len` | `fill_ac_code`'s `length`, `tables.rs:339`; reader advance, `tables.rs:518-537` | the same peek also yields the bit length the reader consumes |
| `lookup_is_exactly_one` | `lookup cs w = some c ∧ ∀ d, lookup cs w = some d → d = c` |  | the table entry is *the* code, not merely one of the matching ones |
| `matches_mod_16`, `fill_mod_16` | `Matches c (w % 2^16) ↔ Matches c w` (for `c.len ≤ 16`), hence `fill cs (w % 2^16) = fill cs w` | `AC_LOOKUP_LEN = 1 << 16`, `tables.rs:283-284` | the 65 536-entry table is complete: only the low 16 bits of a window matter |
| `prefixFreeCheck_sound` | `prefixFreeCheck cs = true → PrefixFree cs` | `tests::ac_codes_are_prefix_free`, `tables.rs:673-696` | the finite predicate check is a sound discharge of the hypothesis, so `decide` may be used for concrete alphabets |

Concrete instances (`by decide`):

| theorem | statement | kind |
|---|---|---|
| `dcLuma_transcription`, `acToy8_transcription` | each table entry read back as a transmission-order bit string equals the documented string | closed computation |
| `dcLuma_wellFormed`, `acToy8_wellFormed` | every toy code satisfies `val < 2^len ∧ len ≤ 16` | closed computation |
| `dcLuma_prefixFree`, `acToy8_prefixFree` | `PrefixFree dcLuma`, `PrefixFree acToy8` | `decide` on `prefixFreeCheck`, then `prefixFreeCheck_sound` |
| `dcLuma_lookup_100`, `dcLuma_lookup_long`, `acToy8_lookup_00100011` | e.g. `lookup dcLuma (1 + 2^9) = some ⟨1,3⟩` | **general theorem** `lookup_eq_some`; only membership and `Matches` are decided |
| `acToy8_rejects_window_0` | `lookup acToy8 0 = none` | closed computation |
| `dcLuma_len_le_16`, `dcLuma_lookup_ignores_high_bits` | the high bits of a window are irrelevant | general, from `fill_mod_16` |

`dcLuma` is the twelve luma DC size codes of `DC_LUMA_CODES` (`tables.rs:42-55`), a
prefix-free space with mixed lengths; `acToy8` is six 8-bit codes of `AC_CODES`
(`tables.rs:103-107`, `180-181`), prefix-free because equal-length distinct codes always
are.

**A precision note on the statement.** The task's phrasing — "the lookup on a window that
a code prefixes returns *that* code" — is true only for a prefix-free list, and the proof
makes the reason explicit. `fill_eq_some_of_unique` states the exact condition: the window
has *exactly one* matching code. Without it, the fill returns the **last** matching code in
the list (that is `fill_cons_some`/`fill_cons_none`), which is still a documented code that
prefixes the window (`fill_mem`, `fill_matches`) but need not be the one you asked about.
So the statement is not weakened: it is stated with the hypothesis that makes it true, and
the hypothesis-free half is recorded next to it.

**What is not proved.** Prefix-freeness of the whole 123-code AC space. Transcribing 123
codes by hand risks proving a property of a different table, so it is left as the
explicit hypothesis `PrefixFree cs` — exactly what `tests::ac_codes_are_prefix_free`
asserts. Everything else is general in `cs`. Note that this makes the exhaustive
65 536-window test (`tests::ac_lookup_agrees_with_the_reference_scan_for_every_window`,
`tables.rs:776-798`) *redundant*: `lookup_eq_some` plus `fill_eq_none_iff` say the lookup
agrees with the reference scan on every window whenever the code list is prefix-free.

## 2. `Avconduit/Scramble.lean` — scheme A's chain

The code: `scheme_a_step` (`scramble.rs:219-228`), driven by `transform_words`
(`scramble.rs:174-205`); the comment at `scramble.rs:210-217` claims the last line may be
written `t ^ in ^ key` instead of `t ^ (in ^ key)`, and that scrambling and descrambling
advance the state identically.

The model is over `Nat` (`x ^^^ y` is `Nat.xor`, `<<<`/`>>>` are the Nat shifts);
`wrapping_add` is modelled by `+`, which is harmless: no proof below inspects a key's
value, only that both directions compute the same key from the same state.

| theorem | statement | justifies | optimisation licensed |
|---|---|---|---|
| **`xor_reassoc`** | `a ^^^ (b ^^^ c) = a ^^^ b ^^^ c` | `scramble.rs:210-217`, `227` | the state update may be computed as `t ^ in ^ key`, so it can start from `t` and `in` before `key` is ready |
| `xor_cancel`, `xor_state` | `(a ^ b) ^ b = a`; `(t ^ (in ^ key)) ^ key = t ^ in` | `scramble.rs:224-227` | the key cancels, and the descrambler's second state word is the scrambler's |
| **`descramble_scramble`** | `(step true st (step false st p).1).1 = p` | `scramble.rs:219-228` | one step is invertible: descramble after scramble is the identity |
| **`state_roundtrip`** | `(step true st (step false st p).1).2 = (step false st p).2` | `scramble.rs:210-217`, `225` | the state chain does not depend on the direction, so one state may be carried across header and payload (`scramble.rs:104-114`) |
| `two_word_outputs` | the two ciphertext words are the plaintext words XORed with consecutive keys | `scramble.rs:174-205` | the descrambler has the same key sequence as the scrambler |
| **`chain_roundtrip`** | `(chain true st (chain false st l).1).1 = l` and both chains end in the same state | `scramble.rs:174-205` | the *loop*, not just one word, is a round trip that leaves the generator where the scrambler left it |
| **`two_word_roundtrip`** | the same for `[p, q]` | `scramble.rs:174-205` | the two-word case: the smallest body that exercises the state carry |
| `scheme_b_inverse_multiplier` | `0x9E37_79B9_7F4A_7C15 * 0xF1DE_83E1_9937_733D = 1 (mod 2^64)` | `scramble.rs:48-52` | bonus: scheme B's documented inverse multiplier, checked |

All of these are general; none is by `decide`.

**One direction only.** The step is invertible *for a fixed state* (so `descramble_scramble`
is the left inverse, and the map `input ↦ (output, next state)` is injective), but the
scheme is not symmetric per step: scrambling a descrambled word at the *new* state does
not reproduce the original. Nothing weaker is claimed.

## 3. `Avconduit/Separable.lean` — the inverse DCT

The code: `inverse_dct` (`block.rs:266-321`), row pass at `block.rs:278-294`, column pass
at `block.rs:296-318`, over the basis of `basis::table` (`basis.rs:15-31`).

The model is over `Int` with the basis abstract (`b : Nat → Nat → Int`), so no
trigonometry is needed — only bilinearity. Indices follow the code: `c v u` is
`coefficients[8v+u]`, the coefficient at row `v` and frequency `u`; `b u x` is
`TABLE[u][x]`. `rowPass c b v x = Σ_u b u x * c v u`, `columnPass c b x y = Σ_v b v y *
rowPass c b v x`, and `direct c b x y = Σ_u Σ_v c v u * b u x * b v y`.

| theorem | statement | justifies | optimisation licensed |
|---|---|---|---|
| `sum_congr`, `sum_add`, `sum_zero`, `sum_mul_left` | the usual finite-sum algebra | `block.rs:286-293`, `307-312` | a constant basis weight distributes into the inner sum |
| **`sum_comm`** | `Σ_i Σ_j f i j = Σ_j Σ_i f i j` | `block.rs:278-318` | **the finite-sum exchange**: the two passes may be read as one double sum over `u` and `v` |
| **`columnPass_eq_direct`** | `columnPass c b x y = direct c b x y` | `block.rs:273-321` | **separability**: the 1-D passes compute the 2-D transform (1024 rather than 4096 multiply-adds per block) |
| `direct_swap` | the double sum may be accumulated in either frequency order | `block.rs:4-5`, `268-272` | the identity is symmetric in the two axes |
| `direct_is_separable` | `direct c b x y = Σ_v b v y * rowPass c b v x` | `block.rs:273-321` | the column pass is a one-dimensional transform applied eight times, not 64 fresh sums |
| `zero_coefficient_term` | `w * (0 : Int) = 0` | `block.rs:268-272` | a zero coefficient's term is exactly zero |
| `add_zero_term` | `acc + w * 0 = acc` | `block.rs:268-272`, `286-293` | **adding an exact zero term does not change the sum** — the dropped branch |
| **`rowPass_zero_row`** | `(∀ u, c v u = 0) → rowPass c b v x = 0` | `block.rs:279-284` | an all-zero row sums to zero |
| **`rowPass_omits_zero_coefficient`** | `c v k = 0 → Σ_u (if u = k then 0 else b u x * c v u) = rowPass c b v x` | `block.rs:268-272` | a zero coefficient inside a used row adds exactly nothing |
| **`columnPass_skips_zero_row`** | `(∀ u, c v₀ u = 0) → Σ_v (if v = v₀ then 0 else b v y * rowPass …) = columnPass c b x y` | `block.rs:300-305` | the `used_rows` skip is exact |

All of these are general, over an arbitrary coefficient table and basis; none is by
`decide`.

**Exact arithmetic only.** The theorems are over `Int`, where `+` is associative. The
implementation is `f64`, where it is not — which is why §6.2 fixes the summation order and
the code preserves it (`block.rs:4-5`, `268-272`). These proofs license the *two-pass
structure* and the *branch drops*, not any reordering of an `f64` sum.

For the branch drops the floating-point step is a small case analysis, done here on paper
rather than in Lean: a product `weights[x] * 0.0` is `±0.0`; an accumulator that has only
ever added zero terms is `+0.0` (`0.0 + -0.0 = 0.0`), and `acc + -0.0 = acc` for every
`acc` that arises, so skipping a zero term leaves the accumulator bit-identical; an
all-zero row gives `intermediate[v] = +0.0`, so skipping it does too; and `round_clamped`
(`block.rs:327-333`) maps both zeros to sample 0, so even a sign flip could not change a
sample. The theorems establish the algebraic identity that this reasoning uses.

The proofs do not say that an `f64` two-pass sum equals the mathematical sum; that is the
spec's rounding question, not an algebraic identity.

---

## What is not proved, and why

1. **Prefix-freeness of the real 123-code AC space** (`tables.rs:673-696`). Left as the
   explicit hypothesis of `lookup_eq_some`; proved for two transcribed toy alphabets.
   Reason: hand-transcribing 123 codes invites proving the property of a mistyped table,
   which would be worse than an explicit hypothesis. A transcription generated from the
   Rust table (rather than typed) would close this with the same machinery.
2. **The exhaustive 65 536-window agreement test** (`tables.rs:776-798`) is not re-run in
   Lean — it is *implied* by `lookup_eq_some` and `fill_eq_none_iff` given prefix-freeness
   (see above). That is a statement about the theorem, not a machine-checked run of the
   test.
3. **Floating-point facts.** Core Lean has no IEEE-754 model here, so the `f64` reasoning
   above (zero terms, rounding, and whether an `f64` two-pass sum equals the mathematical
   one) is not machine-checked. The `Int` theorems are the entire algebraic content of the
   identities.
4. **Scheme B's chain invertibility** (`transform_b`, `scramble.rs:234-277`). Only its
   documented multiplier inverse is checked (`scheme_b_inverse_multiplier`); inverting the
   full multiply-add-xor chain would need a model of the state-dependent mask
   (`scheme_b_mask`, `scramble.rs:280-285`) and was outside the requested scope.
5. **The generator's seeding** (`from_seed`, `scramble.rs:143-152`; the seed at
   `scramble.rs:94`). Irrelevant to the two facts proved: the round trip holds for any
   fixed starting state.

## Optimisations the proofs suggest

**Table.**

1. **Drop the 65 536-window exhaustive test.** `tests::ac_lookup_agrees_with_the_reference_scan_for_every_window`
   (`tables.rs:776-798`) is implied by prefix-freeness plus the fill rule
   (`lookup_eq_some`, `fill_eq_none_iff`). The pairwise prefix-free test plus the proof is
   the whole obligation; the exhaustive scan adds no independent evidence.
2. **The fill order is irrelevant.** `lookup_eq_some` needs only "at most one code matches
   a window"; the "no fill overwrites a different code's window" comment
   (`tables.rs:296-298`) is now a theorem. `build_ac_lookup` may fill in any order, and
   `fill_ac_code` need not be last-wins — useful if the table is ever generated from a
   sorted or reordered list.
3. **A two-level table is enough, and much smaller.** `AC_LOOKUP` is 65 536 entries
   (`tables.rs:283-284`) because a single level must index the whole 16-bit window. With
   prefix-freeness, a first level on the first 8 bits decides either a complete short code
   or a bucket of longer codes that share those bits; their 8-bit tails are themselves
   prefix-free, so a second level on the next 8 bits finishes the job. That turns the
   256 KB static table into a few KB with the same single dependent load per code, and
   many codes resolve at the first level. `fill_mod_16` is what makes the first-level
   indexing sound.

**Scramble.**

4. **The re-association is the code's own optimisation, now proved** (`xor_reassoc`): the
   state update can start from `t` and `in` and only needs `key` at the last XOR. The
   identity also shows descrambling could update the state as `t ^ out` (one XOR instead
   of two, since `out` is the recovered plaintext) — but that puts a second XOR behind
   `key` on the critical path, while the current form needs only one. For this serial
   chain the code's formulation is the latency-optimal one; the proof says both are
   correct.

**Separable.**

5. **One pass routine instead of two.** `sum_comm` shows the two passes are the same
   computation with the axes exchanged; a single `pass` function applied twice (with a
   transpose between) computes `direct` and would halve the transform code. The encoder's
   forward transform of §4.2 uses the same basis (`basis.rs:1-8`), so the same routine
   could serve both directions — but only if the `f64` summation order each path needs is
   preserved, which the `Int` theorem does not by itself guarantee.
6. **`used_rows` can go.** `columnPass_skips_zero_row` and `rowPass_zero_row` show the
   skip is exact, so the separate `[bool; 8]` (`block.rs:276`, `284`, `302-305`) could be
   derived from the intermediate row (`intermediate[v]` is all zeros exactly when the
   coefficient row is), removing two writes and a read per block. It does not license
   branching on *individual* zero coefficients inside a used row: the proof shows the term
   is exactly zero, and the code's multiply is cheaper than a branch.

