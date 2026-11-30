import Init

/-!
# Scheme A's word chain is invertible

`crates/avconduit-relay/src/session/scramble.rs` scrambles a body with the two-word
generator of §3.4.  `scheme_a_step` (scramble.rs:219-228) computes

    x        = s0 ^ (s0 << 23)
    t        = x ^ s1 ^ (x >> 17) ^ (s1 >> 26)
    key      = t + s1
    output   = input ^ key
    next     = t ^ input ^ (if descrambling then key else 0)

and the code comments justify the last line by "XOR is associative, so the last line is
the same word whether it is written as `t ^ (in ^ key)` or as `t ^ in ^ key`".  This
file proves the two facts that comment rests on:

* `xor_reassoc` — the re-association, in the direction the implementation uses it;
* `descramble_scramble` and `state_roundtrip` — one step is invertible, and the state
  after descrambling a scrambled word is the state the scrambler had, which is what
  makes the *chain*, and not just one word, a round trip.  `chain_roundtrip` proves
  that for the whole loop and `two_word_roundtrip` for the two-word case.

The model is over `Nat`, which models the bit operations exactly: `x ^^^ y` is
`Nat.xor`, and `<<<`/`>>>` are `Nat.shiftLeft`/`Nat.shiftRight`.  `wrapping_add` is
modelled by `+`; nothing below inspects a key's numeric value, only that both
directions compute the same key from the same state, so the missing truncation cannot
change any statement here.
-/

namespace Avconduit.Scramble

/-! ## The step -/

/-- The two-word generator state, `struct SchemeA { s0, s1 }` (scramble.rs:136-141). -/
structure State where
  /-- First state word. -/
  s0 : Nat
  /-- Second state word. -/
  s1 : Nat
  deriving DecidableEq, Repr

/-- `x = s0 ^ (s0 << 23)`, the first line of `scheme_a_step` (scramble.rs:220). -/
def x (s0 : Nat) : Nat := s0 ^^^ (s0 <<< 23)

/-- `t = x ^ s1 ^ (x >> 17) ^ (s1 >> 26)`, the second line (scramble.rs:221). -/
def t (s0 s1 : Nat) : Nat :=
  x s0 ^^^ s1 ^^^ (x s0 >>> 17) ^^^ (s1 >>> 26)

/-- The key word `key = t.wrapping_add(s1)` (scramble.rs:222).

`wrapping_add` is modelled as `+`: a key only ever enters these proofs as "the same
value in both directions", so its truncation is immaterial. -/
def key (s0 s1 : Nat) : Nat := t s0 s1 + s1

/-- One step of the chain: the output word and the next state, i.e. `scheme_a_step`
returning `(output, s1, next0)` (scramble.rs:219-228).  `descramble` is the
`DESCRAMBLE` const parameter, which selects whether the key is fed back into the
second state word (`recovered`, scramble.rs:225). -/
def step (descramble : Bool) (st : State) (input : Nat) : Nat × State :=
  let k := key st.s0 st.s1
  let recovered := if descramble then k else 0
  (input ^^^ k, ⟨st.s1, t st.s0 st.s1 ^^^ input ^^^ recovered⟩)

/-- The word loop of `transform_words` (scramble.rs:174-205): the output words and the
state the chain ends in.  A buffer is a list of 64-bit words; the zero-padded tail
(scramble.rs:187-200) is just one more word, so it needs no separate model. -/
def chain (descramble : Bool) : State → List Nat → List Nat × State
  | st, [] => ([], st)
  | st, w :: ws =>
      let r := step descramble st w
      let rest := chain descramble r.2 ws
      (r.1 :: rest.1, rest.2)

/-! ## The XOR facts

`Nat.xor` in core is defined a bit at a time; these lemmas are the whole of the bit
algebra the chain needs. -/

/-- The re-association the implementation uses: the next state word written as
`t ^ (input ^ key)` is the same word as `t ^ input ^ key`, which is the form
`scheme_a_step` computes (scramble.rs:214-217, 227) because it lets the state update
begin as soon as `t` and `input` are known instead of waiting for the output word. -/
theorem xor_reassoc (a b c : Nat) : a ^^^ (b ^^^ c) = a ^^^ b ^^^ c :=
  (Nat.xor_assoc a b c).symm

/-- `(a ^ b) ^ b = a`: the key cancels, which is why one step is invertible. -/
theorem xor_cancel (a b : Nat) : (a ^^^ b) ^^^ b = a := by
  rw [Nat.xor_assoc, Nat.xor_self, Nat.xor_zero]

/-- `(t ^ (input ^ key)) ^ key = t ^ input`: the descrambler's second state word is
the scrambler's, so the state chain does not depend on the direction. -/
theorem xor_state (t input key : Nat) :
    (t ^^^ (input ^^^ key)) ^^^ key = t ^^^ input := by
  rw [Nat.xor_assoc, xor_cancel]

/-! ## One step is invertible -/

/-- Descrambling a scrambled word returns the plaintext: `(p ^ key) ^ key = p`. -/
theorem descramble_scramble (st : State) (p : Nat) :
    (step true st (step false st p).1).1 = p := by
  simp [step, xor_cancel]

/-- The state after descrambling a scrambled word is the state the scrambler had.  The
`DESCRAMBLE` branch feeds the key back into the second state word rather than the
plaintext precisely so that this holds without the descrambler knowing the plaintext
(scramble.rs:210-217): the descrambler's update is `t ^ cipher ^ key`, and
`cipher ^ key` is the plaintext the scrambler used. -/
theorem state_roundtrip (st : State) (p : Nat) :
    (step true st (step false st p).1).2 = (step false st p).2 := by
  simp [step]
  exact xor_state _ _ _

/-! ## The chain round trip -/

/-- The two ciphertext words are the plaintext words XORed with consecutive keys, so
the descrambler has the same key sequence available to it. -/
theorem two_word_outputs (st : State) (p q : Nat) :
    (chain false st [p, q]).1
      = [p ^^^ key st.s0 st.s1,
         q ^^^ key (step false st p).2.s0 (step false st p).2.s1] := by
  simp [chain, step]

/-- The whole loop is a round trip: descrambling the outputs of the scrambling chain
returns the inputs, and leaves the generator in the state the scrambler reached.  The
second half is what lets one state be carried across the extension header and the
payload (scramble.rs:104-114). -/
theorem chain_roundtrip (st : State) (l : List Nat) :
    (chain true st (chain false st l).1).1 = l ∧
    (chain true st (chain false st l).1).2 = (chain false st l).2 := by
  induction l generalizing st with
  | nil => exact ⟨rfl, rfl⟩
  | cons p ps ih =>
      -- The descrambler must start its second word from the state the scrambler left,
      -- which is `state_roundtrip`; the rest is the induction hypothesis.
      have hst : (step true st (step false st p).1).2 = (step false st p).2 :=
        state_roundtrip st p
      simp only [chain]
      rw [descramble_scramble, hst]
      have h1 := (ih (step false st p).2).1
      have h2 := (ih (step false st p).2).2
      exact ⟨by rw [h1], h2⟩

/-- The two-word case the task asks for, spelled out: a two-word buffer — the smallest
body that exercises the state carry — comes back unchanged, and the generator ends in
the state the scrambler left. -/
theorem two_word_roundtrip (st : State) (p q : Nat) :
    (chain true st (chain false st [p, q]).1).1 = [p, q] ∧
    (chain true st (chain false st [p, q]).1).2 = (chain false st [p, q]).2 :=
  chain_roundtrip st [p, q]

/-! ## A check on the neighbouring scheme

Not part of scheme A, but the same file documents it: `SCHEME_B_INVERSE` is "Scheme B's
inverse multiplier, satisfying `G · G_INV = 1` modulo 2^64" (scramble.rs:51-52).  That
is a single 64-bit computation, so it can simply be decided. -/

/-- `0x9E37_79B9_7F4A_7C15 · 0xF1DE_83E1_9937_733D = 1 (mod 2^64)`: scheme B's inverse
multiplier is the multiplier's inverse in `Z/2^64` (scramble.rs:48-52), which is what
makes `wrapping_mul` undoable in `transform_b` (scramble.rs:253-267). -/
theorem scheme_b_inverse_multiplier :
    (0x9E3779B97F4A7C15 * 0xF1DE83E19937733D) % 2 ^ 64 = 1 := by decide

end Avconduit.Scramble
