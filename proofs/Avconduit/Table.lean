import Init

/-!
# The AC lookup table's fill is correct

`crates/avconduit-relay/src/codec/tables.rs` replaced a per-length scan of `AC_CODES`
by one 16-bit table lookup.  `AC_LOOKUP` (tables.rs:292) is built at compile time by
`build_ac_lookup` (tables.rs:299-329), which writes each code's symbol into every
16-bit window the code prefixes (`fill_ac_code`, tables.rs:333-351), and
`read_ac_symbol` (tables.rs:518-537) reads `AC_LOOKUP[reader.peek(16)]`.

The justification in the code is the comment at tables.rs:228-234: "The lookup exists
because that code space is prefix-free, so the first matching length is the only one
there can be: a window holding a code at its low end stands for that code whatever
follows it, and a window that is no code at any length is rejected."

This file proves exactly that:

* `Matches` is `prefixes`: the window's low `len` bits are the code's bits, which is
  what `BitReader::peek` presents (`code_value`, tables.rs:357-371, is LSB-first).
* `fill` is `build_ac_lookup`'s fill, later codes overwriting earlier ones in the same
  order (`AC_CODES`, then `EOB_CODE`, then `ESC_CODE`).
* `lookup_eq_some` is the general statement, with prefix-freeness as an explicit
  hypothesis: the lookup on a window a code prefixes returns *that* code, carrying its
  length.  `fill_matches`/`fill_mem` are the other half — the table never returns a
  code that does not prefix the window — and `fill_eq_none_iff` is the rejection case
  (the twelve-zero window of tables.rs:515-517).
* `dcLuma_prefixFree` and `acToy8_prefixFree` discharge the hypothesis for concrete
  toy alphabets copied from the tables, by `decide` on the finite prefix-free check
  `prefixFreeCheck`; `lookup_eq_some` is what makes each of their lookups correct.

Prefix-freeness of the *whole* 123-code AC space is not proved here: transcribing 123
codes by hand would risk proving a different table's property.  The hypothesis is
exactly the property `tests::ac_codes_are_prefix_free` asserts for the real table.
-/

namespace Avconduit.Table

/-! ## Codes and windows -/

/-- A code word as `tables::code_value` sees it: `val` is the LSB-first bit pattern
(character `i` of the transmitted code is bit `i`) and `len` its length in bits. -/
structure Code where
  /-- The bit pattern, bit `i` being the `i`-th bit on the wire. -/
  val : Nat
  /-- The number of bits, at most 16 for a code resolved by one peek. -/
  len : Nat
  deriving DecidableEq, Repr

/-! `Matches`, `Prefix` and `Code.Wf` are `abbrev`s so that their `Decidable`
instances are visible to `decide`, which is how the concrete alphabets below are
checked. -/

/-- A well-formed code: it fits in its length and in the 16-bit window it is looked up
in (`AC_CODE_MAX_BITS`, tables.rs:226). -/
abbrev Code.Wf (c : Code) : Prop := c.val < 2 ^ c.len ∧ c.len ≤ 16

/-- The 16-bit window `w` starts with the code: the window's low `len` bits are the
code's bits.  `BitReader::peek` returns the window with bit 0 first on the wire, so
this is "the next `len` bits are the code". -/
abbrev Matches (c : Code) (w : Nat) : Prop := w % 2 ^ c.len = c.val

/-- `a` is a prefix of `b`: `a` is no longer than `b` and `a`'s bits are `b`'s low
bits. -/
abbrev Prefix (a b : Code) : Prop := a.len ≤ b.len ∧ b.val % 2 ^ a.len = a.val

/-- The code space is prefix-free: no two distinct codes are prefixes of one another.
This is the property `tests::ac_codes_are_prefix_free` asserts of `AC_CODES` plus
`EOB_CODE` and `ESC_CODE`. -/
def PrefixFree (cs : List Code) : Prop :=
  ∀ a ∈ cs, ∀ b ∈ cs, a ≠ b → ¬ Prefix a b

/-! ## The fill and the lookup -/

/-- The table fill of `build_ac_lookup`: a code writes its symbol into every window it
prefixes, and a later code overwrites an earlier one, in list order — exactly the
order in which `build_ac_lookup` fills `AC_CODES`, then `EOB_CODE`, then `ESC_CODE`
(tables.rs:299-329).  `none` is `KIND_NONE`: no code prefixes the window. -/
def fill : List Code → Nat → Option Code
  | [], _ => none
  | c :: cs, w =>
      match fill cs w with
      | some d => some d
      | none => if Matches c w then some c else none

/-- The lookup is `AC_LOOKUP[window]`, with the entry's `length` field being the
returned code's `len`. -/
def lookup (cs : List Code) (w : Nat) : Option Code := fill cs w

/-! ## The fill's two halves -/

theorem fill_cons_some {c : Code} {cs : List Code} {w : Nat} {d : Code}
    (h : fill cs w = some d) : fill (c :: cs) w = some d := by
  simp only [fill, h]

theorem fill_cons_none {c : Code} {cs : List Code} {w : Nat}
    (h : fill cs w = none) :
    fill (c :: cs) w = if Matches c w then some c else none := by
  simp only [fill, h]

/-- A window that a code covers is written with *that* code: no other code can claim
it, and the fill never invents a symbol. -/
theorem fill_mem : (cs : List Code) → (w : Nat) → (d : Code) →
    fill cs w = some d → d ∈ cs
  | [], _, _, h => by simp [fill] at h
  | c :: cs, w, d, h => by
      cases hcs : fill cs w with
      | none =>
          rw [fill_cons_none hcs] at h
          by_cases hm : Matches c w
          · rw [ite_eq_left hm] at h
            simp only [Option.some.injEq] at h
            subst h
            exact List.mem_cons_self
          · rw [ite_eq_right hm] at h
            simp at h
      | some e =>
          rw [fill_cons_some hcs] at h
          simp only [Option.some.injEq] at h
          subst h
          exact List.mem_cons_of_mem c (fill_mem cs w e hcs)

/-- The lookup never returns a code that does not prefix the window: this is the half
that makes one peek enough — whatever follows the code in the window cannot change the
answer. -/
theorem fill_matches : (cs : List Code) → (w : Nat) → (d : Code) →
    fill cs w = some d → Matches d w
  | [], _, _, h => by simp [fill] at h
  | c :: cs, w, d, h => by
      cases hcs : fill cs w with
      | none =>
          rw [fill_cons_none hcs] at h
          by_cases hm : Matches c w
          · rw [ite_eq_left hm] at h
            simp only [Option.some.injEq] at h
            subst h
            exact hm
          · rw [ite_eq_right hm] at h
            simp at h
      | some e =>
          rw [fill_cons_some hcs] at h
          simp only [Option.some.injEq] at h
          subst h
          exact fill_matches cs w e hcs

/-- A window that no code prefixes is rejected, whatever the codes in the list are. -/
theorem fill_none : (cs : List Code) → (w : Nat) →
    fill cs w = none → ∀ d ∈ cs, ¬ Matches d w
  | [], _, _, d, hd => by simp at hd
  | c :: cs, w, h, d, hd => by
      cases hcs : fill cs w with
      | none =>
          rw [fill_cons_none hcs] at h
          have hc : ¬ Matches c w := by
            intro hm
            rw [ite_eq_left hm] at h
            simp at h
          rcases List.mem_cons.mp hd with rfl | hd'
          · exact hc
          · exact fill_none cs w hcs d hd'
      | some e =>
          rw [fill_cons_some hcs] at h
          simp at h

/-- The lookup returns `none` exactly for the windows that are no code at any length
(the twelve-zero window of tables.rs:515-517 is the one such window left in the AC
space). -/
theorem fill_eq_none_iff {cs : List Code} {w : Nat} :
    fill cs w = none ↔ ∀ d ∈ cs, ¬ Matches d w := by
  constructor
  · intro h d hd
    exact fill_none cs w h d hd
  · intro h
    cases hf : fill cs w with
    | none => rfl
    | some d => exact absurd (fill_matches cs w d hf) (h d (fill_mem cs w d hf))

/-! ## Prefix-freeness gives uniqueness -/

/-- If `a` is no longer than `b` and both prefix the same window, then `a` is a prefix
of `b`.  This is where the 16-bit window is used: `2 ^ a.len` divides `2 ^ b.len`, so
dropping the high bits of the window twice is dropping them once. -/
theorem prefix_of_matches {a b : Code} {w : Nat} (hle : a.len ≤ b.len)
    (hwa : Matches a w) (hwb : Matches b w) : Prefix a b := by
  refine ⟨hle, ?_⟩
  calc b.val % 2 ^ a.len = (w % 2 ^ b.len) % 2 ^ a.len := by rw [hwb]
    _ = w % 2 ^ a.len := Nat.mod_mod_of_dvd w (Nat.pow_dvd_pow 2 hle)
    _ = a.val := hwa

/-- Prefix-freeness is exactly what makes a window's code unique. -/
theorem eq_of_matches {cs : List Code} (hpf : PrefixFree cs) {a b : Code} {w : Nat}
    (ha : a ∈ cs) (hb : b ∈ cs) (hwa : Matches a w) (hwb : Matches b w) : a = b := by
  by_cases hne : a = b
  · exact hne
  · rcases Nat.le_total a.len b.len with hle | hle
    · exact absurd (prefix_of_matches hle hwa hwb) (hpf a ha b hb hne)
    · exact absurd (prefix_of_matches hle hwb hwa) (hpf b hb a ha (Ne.symm hne))

/-! ## The lookup is correct -/

/-- The fill, in general: if the window has exactly one code, the fill writes it.  The
proof is the code's own argument — a later code keeps a window it already claimed, and
uniqueness rules out its claiming a window that belongs to another code. -/
theorem fill_eq_some_of_unique : (cs : List Code) → (w : Nat) → (c : Code) →
    c ∈ cs → Matches c w → (∀ d ∈ cs, Matches d w → d = c) → fill cs w = some c
  | [], _, c, hc, _, _ => by simp at hc
  | d :: ds, w, c, hc, hw, huniq => by
      cases hds : fill ds w with
      | none =>
          rw [fill_cons_none hds]
          by_cases hd : Matches d w
          · rw [ite_eq_left hd, huniq d (List.mem_cons_self) hd]
          · rw [ite_eq_right hd]
            -- `c` must be in `ds`, and then the fill of `ds` would already return it.
            have hcds : c ∈ ds := by
              rcases List.mem_cons.mp hc with rfl | h
              · exact absurd hw hd
              · exact h
            have hsome : fill ds w = some c :=
              fill_eq_some_of_unique ds w c hcds hw
                (fun e he hm => huniq e (List.mem_cons_of_mem d he) hm)
            rw [hsome] at hds
            simp at hds
      | some e =>
          rw [fill_cons_some hds]
          have he : e = c :=
            huniq e (List.mem_cons_of_mem d (fill_mem ds w e hds))
              (fill_matches ds w e hds)
          rw [he]

/-- **The table fill is correct.**  For a prefix-free code list, the lookup on any
window that a code prefixes returns that code, with its length: `some c` carries
`c.len`, which is the `length` field the table entry is written with, so one peek both
identifies the symbol and tells the reader how many bits it consumed. -/
theorem lookup_eq_some {cs : List Code} (hpf : PrefixFree cs) {c : Code} {w : Nat}
    (hc : c ∈ cs) (hw : Matches c w) : lookup cs w = some c :=
  fill_eq_some_of_unique cs w c hc hw (fun _ hd hwd => eq_of_matches hpf hd hc hwd hw)

/-- The lookup also returns the length.  The table entry's `length` field is the code's
`len` (tables.rs:333-351), so one peek both identifies the symbol and tells
`read_ac_symbol` how many bits it consumed (tables.rs:518-537). -/
theorem lookup_length {cs : List Code} (hpf : PrefixFree cs) {c : Code} {w : Nat}
    (hc : c ∈ cs) (hw : Matches c w) : (lookup cs w).map Code.len = some c.len := by
  rw [lookup_eq_some hpf hc hw]
  rfl

/-- Consequently a window that a code prefixes and that is also no code's window cannot
both happen: prefix-freeness makes the two halves of the lookup agree. -/
theorem lookup_is_exactly_one {cs : List Code} (hpf : PrefixFree cs) {c : Code}
    {w : Nat} (hc : c ∈ cs) (hw : Matches c w) :
    (lookup cs w = some c) ∧ (∀ d, lookup cs w = some d → d = c) := by
  refine ⟨lookup_eq_some hpf hc hw, ?_⟩
  intro d hd
  exact eq_of_matches hpf (fill_mem cs w d hd) hc (fill_matches cs w d hd) hw

/-- The lookup only depends on the low sixteen bits of the window, which is why 65 536
entries are enough for every window a peek can return: the table can be indexed by
`w % 2 ^ 16` (tables.rs:283-292). -/
theorem matches_mod_16 {c : Code} {w : Nat} (h : c.len ≤ 16) :
    Matches c (w % 2 ^ 16) ↔ Matches c w := by
  unfold Matches
  rw [Nat.mod_mod_of_dvd w (Nat.pow_dvd_pow 2 h)]

theorem fill_mod_16 : (cs : List Code) → (w : Nat) → (h : ∀ c ∈ cs, c.len ≤ 16) →
    fill cs (w % 2 ^ 16) = fill cs w
  | [], _, _ => rfl
  | c :: cs, w, h => by
      have hc : c.len ≤ 16 := h c (List.mem_cons_self)
      have hcs : ∀ d ∈ cs, d.len ≤ 16 := fun d hd => h d (List.mem_cons_of_mem c hd)
      have hrec : fill cs (w % 2 ^ 16) = fill cs w := fill_mod_16 cs w hcs
      have hm : Matches c (w % 2 ^ 16) ↔ Matches c w := matches_mod_16 hc
      cases hds : fill cs w with
      | none =>
          have hds' : fill cs (w % 2 ^ 16) = none := by rw [hrec, hds]
          rw [fill_cons_none hds, fill_cons_none hds']
          by_cases hcw : Matches c w
          · rw [ite_eq_left hcw, ite_eq_left (hm.mpr hcw)]
          · rw [ite_eq_right hcw, ite_eq_right (fun h' => hcw (hm.mp h'))]
      | some e =>
          have hds' : fill cs (w % 2 ^ 16) = some e := by rw [hrec, hds]
          rw [fill_cons_some hds, fill_cons_some hds']

/-! ## The prefix-free check

The hypothesis of `lookup_eq_some` is a `Prop` over the code list.  To discharge it for
a concrete alphabet, the list is checked by the computable `prefixFreeCheck`, whose
soundness is proved once here; the concrete checks are then `by decide`. -/

/-- The decidable prefix test, as a `Bool`. -/
def isPrefixB (a b : Code) : Bool := decide (Prefix a b)

theorem isPrefixB_eq_true {a b : Code} : isPrefixB a b = true ↔ Prefix a b :=
  decide_eq_true_iff

/-- The computable check: each head is compared with each later member in both
directions, so every unordered pair of distinct members is tested exactly once and no
pair is compared with itself (for which `Prefix a a` would hold). -/
def prefixFreeCheck : List Code → Bool
  | [] => true
  | c :: cs =>
      (cs.all fun d => (isPrefixB c d == false) && (isPrefixB d c == false)) &&
        prefixFreeCheck cs

/-- Soundness of the check: a list that passes it is prefix-free. -/
theorem prefixFreeCheck_sound : (cs : List Code) → prefixFreeCheck cs = true →
    PrefixFree cs
  | [], _ => by intro a ha; simp at ha
  | c :: cs, h => by
      simp only [prefixFreeCheck, Bool.and_eq_true] at h
      obtain ⟨hall, hrec⟩ := h
      have hall' : ∀ d ∈ cs, (isPrefixB c d == false) && (isPrefixB d c == false) = true :=
        List.all_eq_true.mp hall
      have hrec' : PrefixFree cs := prefixFreeCheck_sound cs hrec
      intro a ha b hb hne
      rcases List.mem_cons.mp ha with hca | ha'
      · rcases List.mem_cons.mp hb with hcb | hb'
        · exact fun _ => hne (hca.trans hcb.symm)
        · have hd := hall' b hb'
          simp only [Bool.and_eq_true] at hd
          exact fun hp => by
            have hthis : isPrefixB c b = true := isPrefixB_eq_true.mpr (hca ▸ hp)
            rw [hthis] at hd
            simp at hd
      · rcases List.mem_cons.mp hb with hcb | hb'
        · have hd := hall' a ha'
          simp only [Bool.and_eq_true] at hd
          exact fun hp => by
            have hthis : isPrefixB a c = true := isPrefixB_eq_true.mpr (hcb ▸ hp)
            rw [hthis] at hd
            simp at hd
        · exact hrec' a ha' b hb' hne

/-! ## Concrete toy alphabets

Two alphabets copied from the tables, so that the general statement is applied to real
code words rather than to invented ones.  `Code.bits` reads a code back as the
transmission-order string, which pins the transcription down. -/

/-- The transmission-order bits of a code, bit `i` being character `i` (§3.8). -/
def Code.bits (c : Code) : List Nat :=
  (List.range c.len).map (fun i => (c.val / 2 ^ i) % 2)

/-- The twelve luma DC size codes of `DC_LUMA_CODES` (tables.rs:42-55), as
`(value, length)`.  These are a prefix-free space on their own. -/
def dcLuma : List Code :=
  [ ⟨1, 3⟩,   -- "100"       sz 0
    ⟨0, 2⟩,   -- "00"        sz 1
    ⟨2, 2⟩,   -- "01"        sz 2
    ⟨5, 3⟩,   -- "101"       sz 3
    ⟨3, 3⟩,   -- "110"       sz 4
    ⟨7, 4⟩,   -- "1110"      sz 5
    ⟨15, 5⟩,  -- "11110"     sz 6
    ⟨31, 6⟩,  -- "111110"    sz 7
    ⟨63, 7⟩,  -- "1111110"   sz 8
    ⟨127, 8⟩, -- "11111110"  sz 9
    ⟨255, 9⟩, -- "111111110" sz 10
    ⟨511, 9⟩ ] -- "111111111" sz 11

/-- Six 8-bit codes of `AC_CODES` (tables.rs:103-107 and 180-181), all of length 8.
Codes of equal length are prefix-free exactly when they differ, which is what makes
this a useful second toy: the check is not vacuous for it. -/
def acToy8 : List Code :=
  [ ⟨196, 8⟩, -- "00100011"  (0, 10)
    ⟨68, 8⟩,  -- "00100010"  (0, 11)
    ⟨95, 8⟩,  -- "11111010"  (0, 12)
    ⟨223, 8⟩, -- "11111011"  (0, 13)
    ⟨127, 8⟩, -- "11111110"  (0, 14)
    ⟨255, 8⟩ ] -- "11111111"  (0, 15)

/-- The transcription checks: each value read back is the documented string, so a
typo in the table above cannot pass as a proof about a different code space. -/
theorem dcLuma_transcription :
    (dcLuma.map Code.bits) =
      [ [1, 0, 0], [0, 0], [0, 1], [1, 0, 1], [1, 1, 0], [1, 1, 1, 0],
        [1, 1, 1, 1, 0], [1, 1, 1, 1, 1, 0], [1, 1, 1, 1, 1, 1, 0],
        [1, 1, 1, 1, 1, 1, 1, 0], [1, 1, 1, 1, 1, 1, 1, 1, 0],
        [1, 1, 1, 1, 1, 1, 1, 1, 1] ] := by decide

theorem acToy8_transcription :
    (acToy8.map Code.bits) =
      [ [0, 0, 1, 0, 0, 0, 1, 1], [0, 0, 1, 0, 0, 0, 1, 0],
        [1, 1, 1, 1, 1, 0, 1, 0], [1, 1, 1, 1, 1, 0, 1, 1],
        [1, 1, 1, 1, 1, 1, 1, 0], [1, 1, 1, 1, 1, 1, 1, 1] ] := by decide

/-- Every toy code fits in its length (the `Wf` side condition of a code word). -/
theorem dcLuma_wellFormed : dcLuma.all (fun c => decide c.Wf) = true := by decide

theorem acToy8_wellFormed : acToy8.all (fun c => decide c.Wf) = true := by decide

/-- The luma DC space is prefix-free, by `decide` on the finite check. -/
theorem dcLuma_prefixFree : PrefixFree dcLuma :=
  prefixFreeCheck_sound dcLuma (by decide)

/-- The 8-bit toy space is prefix-free, by `decide` on the finite check. -/
theorem acToy8_prefixFree : PrefixFree acToy8 :=
  prefixFreeCheck_sound acToy8 (by decide)

/-- A 16-bit window starting with `100` resolves to the three-bit DC code `100`, in the
general statement — no `decide` on the lookup itself: the high bits of the window are
arbitrary (`513 = 1 + 512` here). -/
theorem dcLuma_lookup_100 :
    lookup dcLuma (1 + 2 ^ 9) = some ⟨1, 3⟩ :=
  lookup_eq_some dcLuma_prefixFree (by decide) (by decide)

/-- A window starting with `111111110` resolves to the nine-bit code of that shape
however the remaining seven bits are set. -/
theorem dcLuma_lookup_long :
    lookup dcLuma (255 + 2 ^ 10) = some ⟨255, 9⟩ :=
  lookup_eq_some dcLuma_prefixFree (by decide) (by decide)

/-- The eight-bit code `00100011` is found with any high bits above it: this is the
whole point of a 16-bit peek, and `acToy8`'s codes are all length 8. -/
theorem acToy8_lookup_00100011 :
    lookup acToy8 (196 + 2 ^ 8 + 2 ^ 15) = some ⟨196, 8⟩ :=
  lookup_eq_some acToy8_prefixFree (by decide) (by decide)

/-- A window that no code prefixes is rejected, which is the `KIND_NONE` branch: the
eight-bit toy space leaves 250 of the 256 low-byte patterns uncovered, and the zero
byte is one of them. -/
theorem acToy8_rejects_window_0 : lookup acToy8 0 = none := by decide

/-- Every luma DC code is no longer than the 16-bit peek. -/
theorem dcLuma_len_le_16 : ∀ c ∈ dcLuma, c.len ≤ 16 := by
  intro c hc
  have hp : decide c.Wf = true := List.all_eq_true.mp dcLuma_wellFormed c hc
  exact (of_decide_eq_true hp).2

/-- The lookup is independent of the window's high bits: two windows that agree below
bit 16 look up to the same entry, which is what makes a 65 536-entry table complete. -/
theorem dcLuma_lookup_ignores_high_bits (w : Nat) :
    lookup dcLuma (w % 2 ^ 16) = lookup dcLuma w :=
  fill_mod_16 dcLuma w dcLuma_len_le_16

end Avconduit.Table



