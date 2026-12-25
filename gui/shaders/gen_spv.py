#!/usr/bin/env python3
"""Minimal reproducible SPIR-V 1.0 generator for Lisc SDL_gpu Vulkan shaders."""
import os
import struct

# SPIR-V opcodes
OP_EXT_INST_IMPORT = 11
OP_EXT_INST = 12
OP_MEMORY_MODEL = 14
OP_ENTRY_POINT = 15
OP_EXECUTION_MODE = 16
OP_CAPABILITY = 17
OP_TYPE_VOID = 19
OP_TYPE_BOOL = 20
OP_TYPE_INT = 21
OP_TYPE_FLOAT = 22
OP_TYPE_VECTOR = 23
OP_TYPE_IMAGE = 25
OP_TYPE_SAMPLED_IMAGE = 27
OP_TYPE_STRUCT = 30
OP_TYPE_POINTER = 32
OP_TYPE_FUNCTION = 33
OP_CONSTANT = 43
OP_CONSTANT_COMPOSITE = 44
OP_FUNCTION = 54
OP_FUNCTION_END = 56
OP_VARIABLE = 59
OP_LOAD = 61
OP_STORE = 62
OP_ACCESS_CHAIN = 65
OP_DECORATE = 71
OP_MEMBER_DECORATE = 72
OP_COMPOSITE_CONSTRUCT = 80
OP_COMPOSITE_EXTRACT = 81
OP_IMAGE_SAMPLE_IMPLICIT_LOD = 87
OP_FADD = 129
OP_FSUB = 131
OP_FMUL = 133
OP_FDIV = 136
OP_VECTOR_TIMES_SCALAR = 142
OP_SELECT = 169
OP_FORD_LESS_THAN = 184
OP_LABEL = 248
OP_RETURN = 253

# Storage classes
SC_UNIFORM_CONSTANT = 0
SC_INPUT = 1
SC_UNIFORM = 2
SC_OUTPUT = 3

# Decorations
DEC_BLOCK = 2
DEC_BUILTIN = 11
DEC_LOCATION = 30
DEC_BINDING = 33
DEC_DESCRIPTOR_SET = 34
DEC_OFFSET = 35

# GLSL.std.450 ext instructions
GLSL_FABS = 4
GLSL_SQRT = 31
GLSL_FMIN = 37
GLSL_FMAX = 40
GLSL_FCLAMP = 43
GLSL_LENGTH = 66


def enc_str(s: str) -> list[int]:
    b = s.encode("utf-8") + b"\x00"
    while len(b) % 4 != 0:
        b += b"\x00"
    return list(struct.unpack(f"<{len(b) // 4}I", b))


def f32_word(v: float) -> int:
    return struct.unpack("<I", struct.pack("<f", v))[0]


class Spv:
    def __init__(self):
        self.next_id = 1
        self.cap = []
        self.ext = []
        self.mem = []
        self.entry = []
        self.mode = []
        self.dec = []
        self.types = []
        self.body = []
        self.f32_consts = {}
        self.i32_consts = {}

    def id(self) -> int:
        i = self.next_id
        self.next_id += 1
        return i

    @staticmethod
    def ins(op: int, *words: int) -> list[int]:
        return [((len(words) + 1) << 16) | op, *words]

    def init_common(self):
        self.cap += self.ins(OP_CAPABILITY, 1)  # Shader
        self.glsl = self.id()
        self.ext += self.ins(OP_EXT_INST_IMPORT, self.glsl, *enc_str("GLSL.std.450"))
        self.mem += self.ins(OP_MEMORY_MODEL, 0, 1)  # Logical, GLSL450

        self.t_void = self.id()
        self.types += self.ins(OP_TYPE_VOID, self.t_void)
        self.t_fn = self.id()
        self.types += self.ins(OP_TYPE_FUNCTION, self.t_fn, self.t_void)
        self.t_bool = self.id()
        self.types += self.ins(OP_TYPE_BOOL, self.t_bool)
        self.t_bvec4 = self.id()
        self.types += self.ins(OP_TYPE_VECTOR, self.t_bvec4, self.t_bool, 4)
        self.t_i32 = self.id()
        self.types += self.ins(OP_TYPE_INT, self.t_i32, 32, 1)
        self.t_f32 = self.id()
        self.types += self.ins(OP_TYPE_FLOAT, self.t_f32, 32)
        self.t_v2 = self.id()
        self.types += self.ins(OP_TYPE_VECTOR, self.t_v2, self.t_f32, 2)
        self.t_v3 = self.id()
        self.types += self.ins(OP_TYPE_VECTOR, self.t_v3, self.t_f32, 3)
        self.t_v4 = self.id()
        self.types += self.ins(OP_TYPE_VECTOR, self.t_v4, self.t_f32, 4)

    def ptr_ty(self, sc: int, ty: int) -> int:
        p = self.id()
        self.types += self.ins(OP_TYPE_POINTER, p, sc, ty)
        return p

    def c_f32(self, v: float) -> int:
        w = f32_word(v)
        if w not in self.f32_consts:
            cid = self.id()
            self.types += self.ins(OP_CONSTANT, self.t_f32, cid, w)
            self.f32_consts[w] = cid
        return self.f32_consts[w]

    def c_i32(self, v: int) -> int:
        if v not in self.i32_consts:
            cid = self.id()
            self.types += self.ins(OP_CONSTANT, self.t_i32, cid, v & 0xFFFFFFFF)
            self.i32_consts[v] = cid
        return self.i32_consts[v]

    def var(self, ptr_ty: int, sc: int) -> int:
        v = self.id()
        self.types += self.ins(OP_VARIABLE, ptr_ty, v, sc)
        return v

    def op(self, opcode: int, res_ty: int, *args: int) -> int:
        r = self.id()
        self.body += self.ins(opcode, res_ty, r, *args)
        return r

    def glsl_op(self, ext_op: int, res_ty: int, *args: int) -> int:
        r = self.id()
        self.body += self.ins(OP_EXT_INST, res_ty, r, self.glsl, ext_op, *args)
        return r

    def sel_v4(self, cond_bool: int, true_v4: int, false_v4: int) -> int:
        b4 = self.op(OP_COMPOSITE_CONSTRUCT, self.t_bvec4, cond_bool, cond_bool, cond_bool, cond_bool)
        return self.op(OP_SELECT, self.t_v4, b4, true_v4, false_v4)

    def build(self, exec_model: int, interface: list[int], is_frag: bool = False) -> bytes:
        main_id = self.id()
        self.entry += self.ins(OP_ENTRY_POINT, exec_model, main_id, *enc_str("main"), *interface)
        if is_frag:
            self.mode += self.ins(OP_EXECUTION_MODE, main_id, 7)  # OriginUpperLeft
        lbl = self.id()
        fn = (
            self.ins(OP_FUNCTION, self.t_void, main_id, 0, self.t_fn)
            + self.ins(OP_LABEL, lbl)
            + self.body
            + self.ins(OP_RETURN)
            + self.ins(OP_FUNCTION_END)
        )
        words = (
            [0x07230203, 0x00010000, 0, self.next_id, 0]
            + self.cap
            + self.ext
            + self.mem
            + self.entry
            + self.mode
            + self.dec
            + self.types
            + fn
        )
        return struct.pack(f"<{len(words)}I", *words)


def build_ui_vert() -> bytes:
    s = Spv()
    s.init_common()

    # Vertex inputs: loc 0=pos(v2), 1=uv(v2), 2=color(v4), 3=mode(f32)
    p_in_v2 = s.ptr_ty(SC_INPUT, s.t_v2)
    p_in_v4 = s.ptr_ty(SC_INPUT, s.t_v4)
    p_in_f32 = s.ptr_ty(SC_INPUT, s.t_f32)
    in_pos = s.var(p_in_v2, SC_INPUT)
    in_uv = s.var(p_in_v2, SC_INPUT)
    in_col = s.var(p_in_v4, SC_INPUT)
    in_mode = s.var(p_in_f32, SC_INPUT)
    for loc, v in enumerate((in_pos, in_uv, in_col, in_mode)):
        s.dec += s.ins(OP_DECORATE, v, DEC_LOCATION, loc)

    # Outputs: gl_PerVertex { BuiltIn Position }, loc 0=uv, 1=color, 2=mode
    t_per_vtx = s.id()
    s.types += s.ins(OP_TYPE_STRUCT, t_per_vtx, s.t_v4)
    s.dec += s.ins(OP_MEMBER_DECORATE, t_per_vtx, 0, DEC_BUILTIN, 0)  # Position
    s.dec += s.ins(OP_DECORATE, t_per_vtx, DEC_BLOCK)
    out_per_vtx = s.var(s.ptr_ty(SC_OUTPUT, t_per_vtx), SC_OUTPUT)

    p_out_v2 = s.ptr_ty(SC_OUTPUT, s.t_v2)
    p_out_v4 = s.ptr_ty(SC_OUTPUT, s.t_v4)
    p_out_f32 = s.ptr_ty(SC_OUTPUT, s.t_f32)
    out_uv = s.var(p_out_v2, SC_OUTPUT)
    out_col = s.var(p_out_v4, SC_OUTPUT)
    out_mode = s.var(p_out_f32, SC_OUTPUT)
    for loc, v in enumerate((out_uv, out_col, out_mode)):
        s.dec += s.ins(OP_DECORATE, v, DEC_LOCATION, loc)

    # Uniform buffer (set=1, binding=0): { vec2 viewport; vec2 pad; }
    t_ubo = s.id()
    s.types += s.ins(OP_TYPE_STRUCT, t_ubo, s.t_v2, s.t_v2)
    s.dec += s.ins(OP_MEMBER_DECORATE, t_ubo, 0, DEC_OFFSET, 0)
    s.dec += s.ins(OP_MEMBER_DECORATE, t_ubo, 1, DEC_OFFSET, 8)
    s.dec += s.ins(OP_DECORATE, t_ubo, DEC_BLOCK)
    u_var = s.var(s.ptr_ty(SC_UNIFORM, t_ubo), SC_UNIFORM)
    s.dec += s.ins(OP_DECORATE, u_var, DEC_DESCRIPTOR_SET, 1)
    s.dec += s.ins(OP_DECORATE, u_var, DEC_BINDING, 0)
    p_u_v2 = s.ptr_ty(SC_UNIFORM, s.t_v2)

    c0 = s.c_i32(0)
    f0, f1, f2 = s.c_f32(0.0), s.c_f32(1.0), s.c_f32(2.0)

    pos = s.op(OP_LOAD, s.t_v2, in_pos)
    uv = s.op(OP_LOAD, s.t_v2, in_uv)
    col = s.op(OP_LOAD, s.t_v4, in_col)
    mode = s.op(OP_LOAD, s.t_f32, in_mode)

    vp_ptr = s.op(OP_ACCESS_CHAIN, p_u_v2, u_var, c0)
    vp = s.op(OP_LOAD, s.t_v2, vp_ptr)

    px = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, pos, 0)
    py = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, pos, 1)
    vx = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, vp, 0)
    vy = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, vp, 1)

    nx = s.op(OP_FSUB, s.t_f32, s.op(OP_FMUL, s.t_f32, s.op(OP_FDIV, s.t_f32, px, vx), f2), f1)
    ny = s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FMUL, s.t_f32, s.op(OP_FDIV, s.t_f32, py, vy), f2))
    out_p = s.op(OP_COMPOSITE_CONSTRUCT, s.t_v4, nx, ny, f0, f1)

    pos_dst = s.op(OP_ACCESS_CHAIN, p_out_v4, out_per_vtx, c0)
    s.body += s.ins(OP_STORE, pos_dst, out_p)
    s.body += s.ins(OP_STORE, out_uv, uv)
    s.body += s.ins(OP_STORE, out_col, col)
    s.body += s.ins(OP_STORE, out_mode, mode)

    return s.build(0, [in_pos, in_uv, in_col, in_mode, out_per_vtx, out_uv, out_col, out_mode])


def build_quad_frag() -> bytes:
    s = Spv()
    s.init_common()

    in_uv = s.var(s.ptr_ty(SC_INPUT, s.t_v2), SC_INPUT)
    in_col = s.var(s.ptr_ty(SC_INPUT, s.t_v4), SC_INPUT)
    in_mode = s.var(s.ptr_ty(SC_INPUT, s.t_f32), SC_INPUT)
    for loc, v in enumerate((in_uv, in_col, in_mode)):
        s.dec += s.ins(OP_DECORATE, v, DEC_LOCATION, loc)

    out_col = s.var(s.ptr_ty(SC_OUTPUT, s.t_v4), SC_OUTPUT)
    s.dec += s.ins(OP_DECORATE, out_col, DEC_LOCATION, 0)

    # Combined image sampler at set=2, binding=0 (SDL_gpu Vulkan convention)
    t_img = s.id()
    s.types += s.ins(OP_TYPE_IMAGE, t_img, s.t_f32, 1, 0, 0, 0, 1, 0)
    t_simg = s.id()
    s.types += s.ins(OP_TYPE_SAMPLED_IMAGE, t_simg, t_img)
    u_tex = s.var(s.ptr_ty(SC_UNIFORM_CONSTANT, t_simg), SC_UNIFORM_CONSTANT)
    s.dec += s.ins(OP_DECORATE, u_tex, DEC_DESCRIPTOR_SET, 2)
    s.dec += s.ins(OP_DECORATE, u_tex, DEC_BINDING, 0)

    uv = s.op(OP_LOAD, s.t_v2, in_uv)
    col = s.op(OP_LOAD, s.t_v4, in_col)
    mode = s.op(OP_LOAD, s.t_f32, in_mode)
    simg = s.op(OP_LOAD, t_simg, u_tex)

    tex = s.op(OP_IMAGE_SAMPLE_IMPLICIT_LOD, s.t_v4, simg, uv)
    rgba_col = s.op(OP_FMUL, s.t_v4, tex, col)

    cr = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 0)
    cg = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 1)
    cb = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 2)
    ca = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 3)
    tr = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, tex, 0)
    glyph_col = s.op(OP_COMPOSITE_CONSTRUCT, s.t_v4, cr, cg, cb, s.op(OP_FMUL, s.t_f32, ca, tr))

    is_rgba = s.op(OP_FORD_LESS_THAN, s.t_bool, mode, s.c_f32(1.5))
    sampled = s.sel_v4(is_rgba, rgba_col, glyph_col)
    is_solid = s.op(OP_FORD_LESS_THAN, s.t_bool, mode, s.c_f32(0.5))
    final_col = s.sel_v4(is_solid, col, sampled)

    s.body += s.ins(OP_STORE, out_col, final_col)
    return s.build(4, [in_uv, in_col, in_mode, out_col], is_frag=True)


def build_orb_frag() -> bytes:
    s = Spv()
    s.init_common()

    in_loc = s.var(s.ptr_ty(SC_INPUT, s.t_v2), SC_INPUT)
    in_col = s.var(s.ptr_ty(SC_INPUT, s.t_v4), SC_INPUT)
    in_kind = s.var(s.ptr_ty(SC_INPUT, s.t_f32), SC_INPUT)
    for loc, v in enumerate((in_loc, in_col, in_kind)):
        s.dec += s.ins(OP_DECORATE, v, DEC_LOCATION, loc)

    out_col = s.var(s.ptr_ty(SC_OUTPUT, s.t_v4), SC_OUTPUT)
    s.dec += s.ins(OP_DECORATE, out_col, DEC_LOCATION, 0)

    f0, f1 = s.c_f32(0.0), s.c_f32(1.0)
    v3_one = s.id()
    s.types += s.ins(OP_CONSTANT_COMPOSITE, s.t_v3, v3_one, f1, f1, f1)

    loc = s.op(OP_LOAD, s.t_v2, in_loc)
    col = s.op(OP_LOAD, s.t_v4, in_col)
    kind = s.op(OP_LOAD, s.t_f32, in_kind)

    cr = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 0)
    cg = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 1)
    cb = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 2)
    ca = s.op(OP_COMPOSITE_EXTRACT, s.t_f32, col, 3)
    rgb = s.op(OP_COMPOSITE_CONSTRUCT, s.t_v3, cr, cg, cb)

    # kind 0: crisp SDF orb + fuller subtle rim halo
    d = s.glsl_op(GLSL_LENGTH, s.t_f32, loc)
    core_r = s.c_f32(0.118)
    edge_w = s.glsl_op(GLSL_FMAX, s.t_f32, ca, s.c_f32(0.006))
    d_sub = s.op(OP_FSUB, s.t_f32, d, core_r)
    u = s.glsl_op(GLSL_FCLAMP, s.t_f32, s.op(OP_FDIV, s.t_f32, d_sub, edge_w), f0, f1)
    u2 = s.op(OP_FMUL, s.t_f32, u, u)
    body = s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FMUL, s.t_f32, u2, s.op(OP_FSUB, s.t_f32, s.c_f32(3.0), s.op(OP_FMUL, s.t_f32, s.c_f32(2.0), u))))
    ht = s.glsl_op(
        GLSL_FCLAMP,
        s.t_f32,
        s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FDIV, s.t_f32, s.glsl_op(GLSL_FMAX, s.t_f32, d_sub, f0), s.c_f32(0.275 - 0.118))),
        f0,
        f1,
    )
    ht25 = s.op(OP_FMUL, s.t_f32, s.op(OP_FMUL, s.t_f32, ht, ht), s.glsl_op(GLSL_SQRT, s.t_f32, ht))
    halo = s.op(OP_FMUL, s.t_f32, s.c_f32(0.28), ht25)
    oa_in = s.glsl_op(GLSL_FCLAMP, s.t_f32, s.glsl_op(GLSL_FMAX, s.t_f32, body, halo), f0, f1)
    o_a = s.op(OP_SELECT, s.t_f32, s.op(OP_FORD_LESS_THAN, s.t_bool, d, s.c_f32(0.275)), oa_in, f0)

    rr = s.op(OP_FDIV, s.t_f32, d, s.op(OP_FADD, s.t_f32, core_r, edge_w))
    center = s.glsl_op(GLSL_FMAX, s.t_f32, s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FMUL, s.t_f32, rr, rr)), f0)
    o_boost = s.op(
        OP_FADD,
        s.t_f32,
        f1,
        s.op(OP_FADD, s.t_f32, s.op(OP_FMUL, s.t_f32, s.c_f32(0.45), center), s.op(OP_FMUL, s.t_f32, s.c_f32(0.12), halo)),
    )
    o_rgb = s.glsl_op(GLSL_FMIN, s.t_v3, s.op(OP_VECTOR_TIMES_SCALAR, s.t_v3, rgb, o_boost), v3_one)
    orb_col = s.op(
        OP_COMPOSITE_CONSTRUCT,
        s.t_v4,
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, o_rgb, 0),
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, o_rgb, 1),
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, o_rgb, 2),
        o_a,
    )

    # kind 1: sleek motion smear
    sl = s.op(OP_FMUL, s.t_f32, s.c_f32(0.5), d)
    st = s.glsl_op(
        GLSL_FCLAMP,
        s.t_f32,
        s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FDIV, s.t_f32, s.glsl_op(GLSL_FMAX, s.t_f32, s.op(OP_FSUB, s.t_f32, sl, s.c_f32(0.24)), f0), s.c_f32(0.26))),
        f0,
        f1,
    )
    st35 = s.op(OP_FMUL, s.t_f32, s.op(OP_FMUL, s.t_f32, s.op(OP_FMUL, s.t_f32, st, st), st), s.glsl_op(GLSL_SQRT, s.t_f32, st))
    sf = s.op(OP_SELECT, s.t_f32, s.op(OP_FORD_LESS_THAN, s.t_bool, sl, s.c_f32(0.5)), st35, f0)
    s_a = s.glsl_op(GLSL_FMIN, s.t_f32, s.op(OP_FMUL, s.t_f32, s.c_f32(1.5), sf), f1)
    s_boost = s.op(OP_FADD, s.t_f32, f1, s.op(OP_FMUL, s.t_f32, s.c_f32(0.5), sf))
    s_rgb = s.glsl_op(GLSL_FMIN, s.t_v3, s.op(OP_VECTOR_TIMES_SCALAR, s.t_v3, rgb, s_boost), v3_one)
    smear_col = s.op(
        OP_COMPOSITE_CONSTRUCT,
        s.t_v4,
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, s_rgb, 0),
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, s_rgb, 1),
        s.op(OP_COMPOSITE_EXTRACT, s.t_f32, s_rgb, 2),
        s_a,
    )

    # kind 2: crisp frequency stem
    lx = s.glsl_op(GLSL_FABS, s.t_f32, s.op(OP_COMPOSITE_EXTRACT, s.t_f32, loc, 0))
    cov = s.glsl_op(
        GLSL_FCLAMP,
        s.t_f32,
        s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FDIV, s.t_f32, s.glsl_op(GLSL_FMAX, s.t_f32, s.op(OP_FSUB, s.t_f32, lx, ca), f0), s.c_f32(0.75))),
        f0,
        f1,
    )
    stem_col = s.op(OP_COMPOSITE_CONSTRUCT, s.t_v4, cr, cg, cb, cov)

    # kind 3: crisp AA rounded quarter-corner (local in [0, 1]^2, ca = aa)
    c_aa = s.glsl_op(GLSL_FCLAMP, s.t_f32, ca, s.c_f32(0.01), s.c_f32(0.25))
    cu = s.glsl_op(
        GLSL_FCLAMP,
        s.t_f32,
        s.op(OP_FDIV, s.t_f32, s.op(OP_FSUB, s.t_f32, d, s.op(OP_FSUB, s.t_f32, f1, c_aa)), c_aa),
        f0,
        f1,
    )
    cu2 = s.op(OP_FMUL, s.t_f32, cu, cu)
    c_cov = s.op(OP_FSUB, s.t_f32, f1, s.op(OP_FMUL, s.t_f32, cu2, s.op(OP_FSUB, s.t_f32, s.c_f32(3.0), s.op(OP_FMUL, s.t_f32, s.c_f32(2.0), cu))))
    corner_col = s.op(OP_COMPOSITE_CONSTRUCT, s.t_v4, cr, cg, cb, c_cov)

    stem_or_corner = s.sel_v4(s.op(OP_FORD_LESS_THAN, s.t_bool, kind, s.c_f32(2.5)), stem_col, corner_col)
    non_orb = s.sel_v4(s.op(OP_FORD_LESS_THAN, s.t_bool, kind, s.c_f32(1.5)), smear_col, stem_or_corner)
    final_col = s.sel_v4(s.op(OP_FORD_LESS_THAN, s.t_bool, kind, s.c_f32(0.5)), orb_col, non_orb)

    s.body += s.ins(OP_STORE, out_col, final_col)
    return s.build(4, [in_loc, in_col, in_kind, out_col], is_frag=True)


def main():
    out_dir = os.path.dirname(os.path.abspath(__file__))
    targets = [
        ("ui.vert.spv", build_ui_vert()),
        ("quad.frag.spv", build_quad_frag()),
        ("orb.frag.spv", build_orb_frag()),
    ]
    for name, data in targets:
        path = os.path.join(out_dir, name)
        with open(path, "wb") as f:
            f.write(data)
        print(f"wrote {name} ({len(data)} bytes)")


if __name__ == "__main__":
    main()
