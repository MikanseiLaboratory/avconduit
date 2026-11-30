// Lean compiler output
// Module: Avconduit.Separable
// Imports: public import Init public meta import Init public import Init
#include <lean/lean.h>
#if defined(__clang__)
#pragma clang diagnostic ignored "-Wunused-parameter"
#pragma clang diagnostic ignored "-Wunused-label"
#elif defined(__GNUC__) && !defined(__CLANG__)
#pragma GCC diagnostic ignored "-Wunused-parameter"
#pragma GCC diagnostic ignored "-Wunused-label"
#pragma GCC diagnostic ignored "-Wunused-but-set-variable"
#endif
#ifdef __cplusplus
extern "C" {
#endif
uint8_t lean_usize_dec_eq(size_t, size_t);
size_t lean_usize_sub(size_t, size_t);
lean_object* lean_array_uget_borrowed(lean_object*, size_t);
lean_object* lean_int_add(lean_object*, lean_object*);
lean_object* lean_int_mul(lean_object*, lean_object*);
lean_object* l_List_range(lean_object*);
lean_object* lean_nat_to_int(lean_object*);
lean_object* lean_array_mk(lean_object*);
lean_object* lean_array_get_size(lean_object*);
uint8_t lean_nat_dec_lt(lean_object*, lean_object*);
size_t lean_usize_of_nat(lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_SIZE;
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0(lean_object*, lean_object*, size_t, size_t, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0___boxed(lean_object*, lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_List_foldrTR___at___00Avconduit_Separable_sum_spec__0(lean_object*, lean_object*, lean_object*);
static lean_once_cell_t lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0_once = LEAN_ONCE_CELL_INITIALIZER;
static lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0;
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum(lean_object*, lean_object*);
static lean_once_cell_t lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once = LEAN_ONCE_CELL_INITIALIZER;
static lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0;
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum8(lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_rowPass___lam__0(lean_object*, lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_rowPass(lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_columnPass___lam__1(lean_object*, lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_columnPass(lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__0(lean_object*, lean_object*, lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__1(lean_object*, lean_object*, lean_object*, lean_object*, lean_object*);
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct(lean_object*, lean_object*, lean_object*, lean_object*);
static lean_object* _init_lp_avconduit_x2dproofs_Avconduit_Separable_SIZE(void){
_start:
{
lean_object* v___x_1_; 
v___x_1_ = lean_unsigned_to_nat(8u);
return v___x_1_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0(lean_object* v_f_2_, lean_object* v_as_3_, size_t v_i_4_, size_t v_stop_5_, lean_object* v_b_6_){
_start:
{
uint8_t v___x_7_; 
v___x_7_ = lean_usize_dec_eq(v_i_4_, v_stop_5_);
if (v___x_7_ == 0)
{
size_t v___x_8_; size_t v___x_9_; lean_object* v___x_10_; lean_object* v___x_11_; lean_object* v___x_12_; 
v___x_8_ = ((size_t)1ULL);
v___x_9_ = lean_usize_sub(v_i_4_, v___x_8_);
v___x_10_ = lean_array_uget_borrowed(v_as_3_, v___x_9_);
lean_inc_ref(v_f_2_);
lean_inc(v___x_10_);
v___x_11_ = lean_apply_1(v_f_2_, v___x_10_);
v___x_12_ = lean_int_add(v___x_11_, v_b_6_);
lean_dec(v_b_6_);
lean_dec(v___x_11_);
v_i_4_ = v___x_9_;
v_b_6_ = v___x_12_;
goto _start;
}
else
{
lean_dec_ref(v_f_2_);
return v_b_6_;
}
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0___boxed(lean_object* v_f_14_, lean_object* v_as_15_, lean_object* v_i_16_, lean_object* v_stop_17_, lean_object* v_b_18_){
_start:
{
size_t v_i_boxed_19_; size_t v_stop_boxed_20_; lean_object* v_res_21_; 
v_i_boxed_19_ = lean_unbox_usize(v_i_16_);
lean_dec(v_i_16_);
v_stop_boxed_20_ = lean_unbox_usize(v_stop_17_);
lean_dec(v_stop_17_);
v_res_21_ = lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0(v_f_14_, v_as_15_, v_i_boxed_19_, v_stop_boxed_20_, v_b_18_);
lean_dec_ref(v_as_15_);
return v_res_21_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_List_foldrTR___at___00Avconduit_Separable_sum_spec__0(lean_object* v_f_22_, lean_object* v_init_23_, lean_object* v_l_24_){
_start:
{
lean_object* v___x_25_; lean_object* v___x_26_; lean_object* v___x_27_; uint8_t v___x_28_; 
v___x_25_ = lean_array_mk(v_l_24_);
v___x_26_ = lean_array_get_size(v___x_25_);
v___x_27_ = lean_unsigned_to_nat(0u);
v___x_28_ = lean_nat_dec_lt(v___x_27_, v___x_26_);
if (v___x_28_ == 0)
{
lean_dec_ref(v___x_25_);
lean_dec_ref(v_f_22_);
return v_init_23_;
}
else
{
size_t v___x_29_; size_t v___x_30_; lean_object* v___x_31_; 
v___x_29_ = lean_usize_of_nat(v___x_26_);
v___x_30_ = ((size_t)0ULL);
v___x_31_ = lp_avconduit_x2dproofs___private_Init_Data_Array_Basic_0__Array_foldrMUnsafe_fold___at___00List_foldrTR___at___00Avconduit_Separable_sum_spec__0_spec__0(v_f_22_, v___x_25_, v___x_29_, v___x_30_, v_init_23_);
lean_dec_ref(v___x_25_);
return v___x_31_;
}
}
}
static lean_object* _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0(void){
_start:
{
lean_object* v___x_32_; lean_object* v___x_33_; 
v___x_32_ = lean_unsigned_to_nat(0u);
v___x_33_ = lean_nat_to_int(v___x_32_);
return v___x_33_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum(lean_object* v_l_34_, lean_object* v_f_35_){
_start:
{
lean_object* v___x_36_; lean_object* v___x_37_; 
v___x_36_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum___closed__0);
v___x_37_ = lp_avconduit_x2dproofs_List_foldrTR___at___00Avconduit_Separable_sum_spec__0(v_f_35_, v___x_36_, v_l_34_);
return v___x_37_;
}
}
static lean_object* _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0(void){
_start:
{
lean_object* v___x_38_; lean_object* v___x_39_; 
v___x_38_ = lean_unsigned_to_nat(8u);
v___x_39_ = l_List_range(v___x_38_);
return v___x_39_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_sum8(lean_object* v_f_40_){
_start:
{
lean_object* v___x_41_; lean_object* v___x_42_; 
v___x_41_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_42_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_41_, v_f_40_);
return v___x_42_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_rowPass___lam__0(lean_object* v_b_43_, lean_object* v_x_44_, lean_object* v_c_45_, lean_object* v_v_46_, lean_object* v_u_47_){
_start:
{
lean_object* v___x_48_; lean_object* v___x_49_; lean_object* v___x_50_; 
lean_inc(v_u_47_);
v___x_48_ = lean_apply_2(v_b_43_, v_u_47_, v_x_44_);
v___x_49_ = lean_apply_2(v_c_45_, v_v_46_, v_u_47_);
v___x_50_ = lean_int_mul(v___x_48_, v___x_49_);
lean_dec(v___x_49_);
lean_dec(v___x_48_);
return v___x_50_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_rowPass(lean_object* v_c_51_, lean_object* v_b_52_, lean_object* v_v_53_, lean_object* v_x_54_){
_start:
{
lean_object* v___f_55_; lean_object* v___x_56_; lean_object* v___x_57_; 
v___f_55_ = lean_alloc_closure((void*)(lp_avconduit_x2dproofs_Avconduit_Separable_rowPass___lam__0), 5, 4);
lean_closure_set(v___f_55_, 0, v_b_52_);
lean_closure_set(v___f_55_, 1, v_x_54_);
lean_closure_set(v___f_55_, 2, v_c_51_);
lean_closure_set(v___f_55_, 3, v_v_53_);
v___x_56_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_57_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_56_, v___f_55_);
return v___x_57_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_columnPass___lam__1(lean_object* v_b_58_, lean_object* v_x_59_, lean_object* v_c_60_, lean_object* v_y_61_, lean_object* v_v_62_){
_start:
{
lean_object* v___f_63_; lean_object* v___x_64_; lean_object* v___x_65_; lean_object* v___x_66_; lean_object* v___x_67_; 
lean_inc(v_v_62_);
lean_inc_ref(v_b_58_);
v___f_63_ = lean_alloc_closure((void*)(lp_avconduit_x2dproofs_Avconduit_Separable_rowPass___lam__0), 5, 4);
lean_closure_set(v___f_63_, 0, v_b_58_);
lean_closure_set(v___f_63_, 1, v_x_59_);
lean_closure_set(v___f_63_, 2, v_c_60_);
lean_closure_set(v___f_63_, 3, v_v_62_);
v___x_64_ = lean_apply_2(v_b_58_, v_v_62_, v_y_61_);
v___x_65_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_66_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_65_, v___f_63_);
v___x_67_ = lean_int_mul(v___x_64_, v___x_66_);
lean_dec(v___x_66_);
lean_dec(v___x_64_);
return v___x_67_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_columnPass(lean_object* v_c_68_, lean_object* v_b_69_, lean_object* v_x_70_, lean_object* v_y_71_){
_start:
{
lean_object* v___f_72_; lean_object* v___x_73_; lean_object* v___x_74_; 
v___f_72_ = lean_alloc_closure((void*)(lp_avconduit_x2dproofs_Avconduit_Separable_columnPass___lam__1), 5, 4);
lean_closure_set(v___f_72_, 0, v_b_69_);
lean_closure_set(v___f_72_, 1, v_x_70_);
lean_closure_set(v___f_72_, 2, v_c_68_);
lean_closure_set(v___f_72_, 3, v_y_71_);
v___x_73_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_74_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_73_, v___f_72_);
return v___x_74_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__0(lean_object* v_c_75_, lean_object* v_u_76_, lean_object* v_b_77_, lean_object* v_x_78_, lean_object* v_y_79_, lean_object* v_v_80_){
_start:
{
lean_object* v___x_81_; lean_object* v___x_82_; lean_object* v___x_83_; lean_object* v___x_84_; lean_object* v___x_85_; 
lean_inc(v_u_76_);
lean_inc(v_v_80_);
v___x_81_ = lean_apply_2(v_c_75_, v_v_80_, v_u_76_);
lean_inc_ref(v_b_77_);
v___x_82_ = lean_apply_2(v_b_77_, v_u_76_, v_x_78_);
v___x_83_ = lean_int_mul(v___x_81_, v___x_82_);
lean_dec(v___x_82_);
lean_dec(v___x_81_);
v___x_84_ = lean_apply_2(v_b_77_, v_v_80_, v_y_79_);
v___x_85_ = lean_int_mul(v___x_83_, v___x_84_);
lean_dec(v___x_84_);
lean_dec(v___x_83_);
return v___x_85_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__1(lean_object* v_c_86_, lean_object* v_b_87_, lean_object* v_x_88_, lean_object* v_y_89_, lean_object* v_u_90_){
_start:
{
lean_object* v___f_91_; lean_object* v___x_92_; lean_object* v___x_93_; 
v___f_91_ = lean_alloc_closure((void*)(lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__0), 6, 5);
lean_closure_set(v___f_91_, 0, v_c_86_);
lean_closure_set(v___f_91_, 1, v_u_90_);
lean_closure_set(v___f_91_, 2, v_b_87_);
lean_closure_set(v___f_91_, 3, v_x_88_);
lean_closure_set(v___f_91_, 4, v_y_89_);
v___x_92_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_93_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_92_, v___f_91_);
return v___x_93_;
}
}
LEAN_EXPORT lean_object* lp_avconduit_x2dproofs_Avconduit_Separable_direct(lean_object* v_c_94_, lean_object* v_b_95_, lean_object* v_x_96_, lean_object* v_y_97_){
_start:
{
lean_object* v___f_98_; lean_object* v___x_99_; lean_object* v___x_100_; 
v___f_98_ = lean_alloc_closure((void*)(lp_avconduit_x2dproofs_Avconduit_Separable_direct___lam__1), 5, 4);
lean_closure_set(v___f_98_, 0, v_c_94_);
lean_closure_set(v___f_98_, 1, v_b_95_);
lean_closure_set(v___f_98_, 2, v_x_96_);
lean_closure_set(v___f_98_, 3, v_y_97_);
v___x_99_ = lean_obj_once(&lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0, &lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0_once, _init_lp_avconduit_x2dproofs_Avconduit_Separable_sum8___closed__0);
v___x_100_ = lp_avconduit_x2dproofs_Avconduit_Separable_sum(v___x_99_, v___f_98_);
return v___x_100_;
}
}
lean_object* initialize_Init(uint8_t builtin);
lean_object* initialize_Init(uint8_t builtin);
lean_object* initialize_Init(uint8_t builtin);
void lean_initialize_runtime_module();
static bool _G_initialized = false;
LEAN_EXPORT lean_object* initialize_avconduit_x2dproofs_Avconduit_Separable(uint8_t builtin) {
lean_object * res;
if (_G_initialized) return lean_io_result_mk_ok(lean_box(0));
_G_initialized = true;
lean_initialize_runtime_module();
res = initialize_Init(builtin);
if (lean_io_result_is_error(res)) return res;
lean_dec_ref(res);
res = initialize_Init(builtin);
if (lean_io_result_is_error(res)) return res;
lean_dec_ref(res);
res = initialize_Init(builtin);
if (lean_io_result_is_error(res)) return res;
lean_dec_ref(res);
lp_avconduit_x2dproofs_Avconduit_Separable_SIZE = _init_lp_avconduit_x2dproofs_Avconduit_Separable_SIZE();
lean_mark_persistent(lp_avconduit_x2dproofs_Avconduit_Separable_SIZE);
return lean_io_result_mk_ok(lean_box(0));
}
#ifdef __cplusplus
}
#endif
