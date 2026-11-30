import Init

/-!
# The inverse DCT is separable, and a zero term adds nothing

`crates/avconduit-relay/src/codec/block.rs` computes the 8×8 inverse DCT of §6.2 in two
passes over the shared basis of `codec/basis.rs`:

* the row pass (block.rs:278-294) accumulates `intermediate[v][x] = Σ_u B[u][x]·c[v][u]`
  in increasing `u`;
* the column pass (block.rs:296-318) accumulates `s[y][x] = Σ_v B[v][y]·intermediate[v][x]`
  in increasing `v`.

This file proves that the two passes equal the 2-D transform they stand for,
`Σ_v Σ_u c[v][u]·B[u][x]·B[v][y]`, and that the two branch drops the code relies on —
skipping an all-zero row, and adding a coefficient that is exactly zero — do not change
any sum.

Everything is over `Int` with the basis abstract (`b : Nat → Nat → Int`), so no
trigonometry is involved; `basis.rs` supplies the numbers, and only bilinearity is
used.  The index convention is the code's: `c v u` is `coefficients[v*8+u]`, the
coefficient at row `v` and frequency `u`, and `b u x` is `TABLE[u][x]`, the weight
frequency `u` applies to sample `x`.

One honest caveat, spelled out in `README.md`: these identities are exact-arithmetic.
The implementation is `f64`, where `+` is not associative, which is why §6.2 fixes the
summation order and the code preserves it (block.rs:4-5, 268-272).  The proofs show the
*mathematical* identity the two-pass structure rests on, and that the branch drops are
exact operations, not that any reordering of an `f64` sum is harmless.
-/

namespace Avconduit.Separable

/-! ## Finite sums -/

/-- The side of a block, `basis::SIZE` (basis.rs:13). -/
abbrev SIZE : Nat := 8

/-- A finite sum over a list of indices. -/
def sum (l : List Nat) (f : Nat → Int) : Int :=
  l.foldr (fun i acc => f i + acc) 0

/-- `Σ_{i<8} f i`, the eight-term sums both passes accumulate. -/
abbrev sum8 (f : Nat → Int) : Int := sum (List.range SIZE) f

@[simp] theorem sum_nil (f : Nat → Int) : sum [] f = 0 := rfl

@[simp] theorem sum_cons (i : Nat) (is : List Nat) (f : Nat → Int) :
    sum (i :: is) f = f i + sum is f := rfl

/-- Two functions that agree on the indices have the same sum. -/
theorem sum_congr {l : List Nat} {f g : Nat → Int} (h : ∀ i ∈ l, f i = g i) :
    sum l f = sum l g := by
  induction l with
  | nil => rfl
  | cons i is ih =>
      rw [sum_cons, sum_cons, h i List.mem_cons_self,
        ih (fun j hj => h j (List.mem_cons_of_mem i hj))]

/-- Sums are additive: the sum of a sum of two functions is the sum of the sums. -/
theorem sum_add {l : List Nat} (f g : Nat → Int) :
    sum l (fun i => f i + g i) = sum l f + sum l g := by
  induction l with
  | nil => simp
  | cons i is ih =>
      rw [sum_cons, sum_cons, sum_cons, ih]
      ac_rfl

/-- The zero sum is zero. -/
theorem sum_zero (l : List Nat) : sum l (fun _ => (0 : Int)) = 0 := by
  induction l with
  | nil => rfl
  | cons i is ih => rw [sum_cons, ih, Int.add_zero]

/-- A constant factor pulls out of a sum.  The passes multiply the basis weight first
(`weights[x] * value`), so this is the direction the code uses. -/
theorem sum_mul_left {l : List Nat} (k : Int) (f : Nat → Int) :
    sum l (fun i => k * f i) = k * sum l f := by
  induction l with
  | nil => simp
  | cons i is ih =>
      rw [sum_cons, sum_cons, ih, Int.mul_add]

/-- **The finite-sum exchange.**  A double sum over two finite index lists can be
accumulated in either order — the step that lets the row pass and the column pass be
written as one double sum over the two frequency axes. -/
theorem sum_comm (l₁ l₂ : List Nat) (f : Nat → Nat → Int) :
    sum l₁ (fun i => sum l₂ (fun j => f i j)) =
      sum l₂ (fun j => sum l₁ (fun i => f i j)) := by
  induction l₁ with
  | nil =>
      rw [sum_nil]
      exact (sum_zero l₂).symm
  | cons i is ih =>
      simp only [sum_cons, ih]
      rw [← sum_add]

/-! ## The two passes -/

/-- `intermediate[v][x]`: the row pass of `inverse_dct` (block.rs:278-294), summing
over the frequency `u` in increasing order. -/
abbrev rowPass (c b : Nat → Nat → Int) (v x : Nat) : Int :=
  sum8 (fun u => b u x * c v u)

/-- `samples[y][x]`: the column pass (block.rs:296-318), summing the used rows in
increasing `v`. -/
abbrev columnPass (c b : Nat → Nat → Int) (x y : Nat) : Int :=
  sum8 (fun v => b v y * rowPass c b v x)

/-- The 2-D inverse DCT of §6.2 as one double sum over the two frequency axes, `u`
outer: `Σ_u Σ_v c[v][u]·B[u][x]·B[v][y]`.  This is the transform the two passes are
supposed to compute. -/
abbrev direct (c b : Nat → Nat → Int) (x y : Nat) : Int :=
  sum8 (fun u => sum8 (fun v => c v u * b u x * b v y))

/-- **Separability.**  The row pass followed by the column pass is the 2-D transform:
the constant basis weight of the outer pass distributes into the inner sum
(`sum_mul_left`), the two frequency sums exchange (`sum_comm`), and the factors of each
term commute (`ac_rfl`). -/
theorem columnPass_eq_direct (c b : Nat → Nat → Int) (x y : Nat) :
    columnPass c b x y = direct c b x y := by
  have h1 : columnPass c b x y
      = sum8 (fun v => sum8 (fun u => b v y * (b u x * c v u))) := by
    apply sum_congr
    intro v _
    rw [← sum_mul_left]
  have h2 : sum8 (fun v => sum8 (fun u => b v y * (b u x * c v u)))
      = sum8 (fun u => sum8 (fun v => b v y * (b u x * c v u))) :=
    sum_comm _ _ _
  have h3 : sum8 (fun u => sum8 (fun v => b v y * (b u x * c v u)))
      = direct c b x y := by
    apply sum_congr
    intro u _
    apply sum_congr
    intro v _
    ac_rfl
  rw [h1, h2, h3]

/-- The exchange as a statement about the transform itself: accumulating the frequency
`u` outside and `v` inside gives the same double sum.  This is what lets the two passes
be seen as one transform over the two axes. -/
theorem direct_swap (c b : Nat → Nat → Int) (x y : Nat) :
    sum8 (fun u => sum8 (fun v => c v u * b u x * b v y)) =
      sum8 (fun v => sum8 (fun u => c v u * b u x * b v y)) :=
  sum_comm _ _ _

/-- The separable form is what the two passes cost: each pass does 8·8·8 multiply-adds
instead of the direct form's 64·64.  The identity above is the licence for the second
(column) pass to be a *pass* — a one-dimensional transform applied eight times — rather
than 64 fresh double sums. -/
theorem direct_is_separable (c b : Nat → Nat → Int) (x y : Nat) :
    direct c b x y
      = sum8 (fun v => b v y * rowPass c b v x) :=
  (columnPass_eq_direct c b x y).symm

/-! ## The zero-term facts

`inverse_dct` drops two things: a whole row whose coefficients are all zero
(block.rs:279-284, and `used_rows` at block.rs:300-305), and — as the comment says —
"a zero coefficient inside a used row adds exactly nothing in double precision"
(block.rs:268-272, 286-293).  Both are the same algebraic fact: `x + 0 = x`. -/

/-- A zero coefficient's term is exactly zero, whatever the basis weight is. -/
theorem zero_coefficient_term (w : Int) : w * (0 : Int) = 0 :=
  Int.mul_zero w

/-- Adding a term that is exactly zero leaves an accumulation unchanged — the
`*cell += weights[x] * 0.0` line the branch drop relies on. -/
theorem add_zero_term (acc w : Int) : acc + w * 0 = acc := by
  rw [Int.mul_zero, Int.add_zero]

/-- A row of zero coefficients sums to zero, so it contributes nothing: this is what
makes `if row.iter().all(|&c| c == 0) { continue }` harmless. -/
theorem rowPass_zero_row (c b : Nat → Nat → Int) (v x : Nat)
    (hrow : ∀ u, c v u = 0) : rowPass c b v x = 0 := by
  calc rowPass c b v x = sum8 (fun _ => (0 : Int)) := by
        apply sum_congr
        intro u _
        rw [hrow u, Int.mul_zero]
    _ = 0 := sum_zero _

/-- Dropping a coefficient that is exactly zero from a row changes nothing: the sum
with that term replaced by an exact `0` is the original sum.  This is the "adds exactly
nothing" claim, stated as a term the pass may skip. -/
theorem rowPass_omits_zero_coefficient (c b : Nat → Nat → Int) (v x k : Nat)
    (hk : c v k = 0) :
    sum8 (fun u => if u = k then 0 else b u x * c v u) = rowPass c b v x := by
  apply sum_congr
  intro u _
  by_cases h : u = k
  · subst h
    simp [hk]
  · rw [ite_eq_right h]

/-- A row the code skips contributes nothing to the column pass either: the column sum
with that row's term replaced by `0` is the original column sum, which is the
`used_rows` optimisation. -/
theorem columnPass_skips_zero_row (c b : Nat → Nat → Int) (x y v₀ : Nat)
    (hrow : ∀ u, c v₀ u = 0) :
    sum8 (fun v => if v = v₀ then 0 else b v y * rowPass c b v x)
      = columnPass c b x y := by
  apply sum_congr
  intro v _
  by_cases h : v = v₀
  · rw [ite_eq_left h]
    subst h
    rw [rowPass_zero_row c b v x hrow, Int.mul_zero]
  · rw [ite_eq_right h]

end Avconduit.Separable




