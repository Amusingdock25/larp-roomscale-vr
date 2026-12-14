//! VR depth stereo for larp (ported from VIctory's `vrdepth.rs`; gta6 workspace, session 26;
//! docs/vr-mod.md "Session 26"). The title renders one view a frame from the head's centre
//! (`super::cam`); larp already copies each frame's depth at the title's upscaler dispatch
//! (`crate::dlssfg::dispatched`, taken for VR too). At each picture shown (the title's own, or one
//! larp's frame generation made between two of them) both eyes are drawn from that picture and the
//! frame's linear depth (made once per frame, in our list, from larp's copy): per pixel a search along
//! the row for the scene pixel whose own parallax lands there (the nearest surface wins; a pixel
//! hidden in the centre view is filled from the background's side). The interface plane goes over at
//! `VICTORY_VR_HUD_DEPTH` (m). Each picture's eyes go to the XR thread (`super::xr`) with the pose
//! they show: a generated picture's pose lies between its two frames' poses.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use super::xr::Posef;

const LINEAR: &str = r#"
#define RS "DescriptorTable(SRV(t0), UAV(u0)), RootConstants(num32BitConstants=4, b0)"
Texture2D<float> depth : register(t0);
RWTexture2D<float> lin : register(u0);
cbuffer C : register(b0) { float near_; float far_; uint mode; uint unused; };
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void cs(uint3 id : SV_DispatchThreadID) {
    uint w, h;
    lin.GetDimensions(w, h);
    if (id.x >= w || id.y >= h) return;
    float d = depth.Load(int3(id.xy, 0));
    float z;
    // mode bit 0: inverted (1 near, 0 far); bit 1: infinite far.
    if (mode == 3) z = near_ / max(d, 1e-7);
    else if (mode == 2) z = near_ / max(1.0 - d, 1e-7);
    else if (mode == 1) z = near_ * far_ / max(near_ + d * (far_ - near_), 1e-7);
    else z = near_ * far_ / max(far_ - d * (far_ - near_), 1e-7);
    lin[id.xy] = min(z, 1e6);
}
"#;

const WARP: &str = r#"
#define RS "DescriptorTable(SRV(t0, numDescriptors=4), visibility=SHADER_VISIBILITY_PIXEL), RootConstants(num32BitConstants=48, b0, visibility=SHADER_VISIBILITY_PIXEL), CBV(b1, visibility=SHADER_VISIBILITY_PIXEL), UAV(u0, visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP), StaticSampler(s1, filter=FILTER_MIN_MAG_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
Texture2D<float4> scene : register(t0);
Texture2D<float4> over : register(t1);
Texture2D<float> lin : register(t2);
Texture2D<float4> panel_tex : register(t3);
// Session 28: the laser's hit distance (metres along the beam, float bits; min over the pixels of the dot), read back.
RWByteAddressBuffer hitbuf : register(u0);
SamplerState smooth_ : register(s0);
SamplerState nearest : register(s1);
cbuffer C : register(b0) {
    float k;          // uv shift per 1/z: P00 * |eye offset| / 2 (uv * metres)
    float dir;        // +1: the source lies to the right (right eye), -1 left
    float zmin;       // nearest depth that still moves (metres)
    float hud_z;      // the interface plane's depth (metres; 0: no shift)
    float2 dscale;    // output uv -> depth texture uv (render size / texture size)
    uint steps;
    uint debug;
    uint has_over;
    float vignette;   // 0..1: the edges darkened (comfort while turning)
    float hole;       // uv: a found surface that overshoots this pixel by more is a disocclusion
    float hud_scale;  // the interface plane shrunk about the centre (VR: corners into view); 1 = as the title draws it
    float tanx;       // the view's tangents of the half field of view (x, y)
    float tany;
    float eye_x;      // this eye's offset from the view's centre (metres, view x)
    float hands;      // 1: virtual hands (the capsules below)
    float4 caps[8];   // 4 capsules: (a, radius), (b, skin); in the view's space (x right, y up, -z forward)
};
// Session 27 (the same for both eyes; view space as above): the laser sight (origin, w = on; direction) and the
// controls panel (centre, w = on; half-width axis; half-height axis).
cbuffer E : register(b1) {
    float4 laser_o;
    float4 laser_d;
    float4 panel_c;
    float4 panel_u;
    float4 panel_v;
    // Session 28: hands, arms, pistol, steering wheel (`hands.rs`): 4 groups (bounding sphere; capsule range) and
    // the capsules ((a, radius), (b, material)); skin colour.
    float4 bounds[8];
    uint4 ranges[8];
    float4 skin;
    float4 shapes[192];
    // Session 30: the theatre's screen (centre, w = on; half-width axis; half-height axis), view space.
    float4 theatre_c;
    float4 theatre_u;
    float4 theatre_v;
    // Session 32: the interface panel (centre, w = on; half-width axis; half-height axis), view space; comfort: x = the
    // blink's fade (0 open .. 1 closed).
    float4 hud_c;
    float4 hud_u;
    float4 hud_v;
    float4 comfort;
};
float capsule(float3 ro, float3 rd, float3 pa, float3 pb, float ra) {
    float3 ba = pb - pa, oa = ro - pa;
    float baba = dot(ba, ba), bard = dot(ba, rd), baoa = dot(ba, oa), rdoa = dot(rd, oa), oaoa = dot(oa, oa);
    float a = baba - bard * bard, b = baba * rdoa - baoa * bard, c = baba * oaoa - baoa * baoa - ra * ra * baba;
    float h = b * b - a * c;
    if (h >= 0.0 && a > 1e-8) {
        float t = (-b - sqrt(h)) / a;
        float y = baoa + t * bard;
        if (y > 0.0 && y < baba) return t;
        float3 oc = (y <= 0.0) ? oa : ro - pb;
        b = dot(rd, oc);
        c = dot(oc, oc) - ra * ra;
        h = b * b - c;
        if (h > 0.0) return -b - sqrt(h);
    }
    return -1.0;
}
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
[RootSignature(RS)]
V vs(uint id : SV_VertexID) {
    V v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.at = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
float Z(float2 uv) { return lin.SampleLevel(nearest, saturate(uv) * dscale, 0); }
float M(float2 uv) { return k / max(Z(uv), zmin); }
// Session 30, the theatre: a cinematic shot (the title's own camera and FOV) on a screen fixed in the room; around it
// a dark room; the interface (subtitles) on the screen too; the controls panel over all.
float4 theatre_ps(float2 uv) {
    float2 ndc = float2(uv.x * 2 - 1, 1 - uv.y * 2);
    float3 ro = float3(eye_x, 0, 0);
    float3 rd = normalize(float3(ndc.x * tanx, ndc.y * tany, -1));
    float3 U = theatre_u.xyz, V = theatre_v.xyz, n = cross(U, V);
    float dn = dot(rd, n);
    float t = abs(dn) > 1e-7 ? dot(theatre_c.xyz - ro, n) / dn : -1;
    float3 q = ro + rd * t - theatre_c.xyz;
    float2 l = float2(dot(q, U) / dot(U, U), dot(q, V) / dot(V, V));
    float3 c = float3(0.012, 0.012, 0.016);
    if (t > 0 && all(abs(l) <= 1)) {
        float2 suv = float2(l.x * 0.5 + 0.5, 0.5 - l.y * 0.5);
        float2 gx = ddx(suv), gy = ddy(suv);
        c = scene.SampleGrad(smooth_, suv, gx, gy).rgb;
        if (has_over != 0) {
            float4 o = over.SampleGrad(smooth_, suv, gx, gy);
            c = saturate(o.rgb + c * (1 - saturate(o.a)));
        }
    } else if (t > 0 && all(abs(l) <= 1.03)) {
        c = float3(0.04, 0.04, 0.05);
    }
    if (panel_c.w > 0) {
        float3 PU = panel_u.xyz, PV = panel_v.xyz, pn = cross(PU, PV);
        float pd = dot(rd, pn);
        float pt = abs(pd) > 1e-7 ? dot(panel_c.xyz - ro, pn) / pd : -1;
        float3 pq = ro + rd * pt - panel_c.xyz;
        float2 pl = float2(dot(pq, PU) / dot(PU, PU), dot(pq, PV) / dot(PV, PV));
        float2 puv = float2(pl.x * 0.5 + 0.5, 0.5 - pl.y * 0.5);
        float2 px = ddx(puv), py = ddy(puv);
        if (pt > 0 && all(abs(pl) <= 1)) {
            // Session 33 `ui`: the interface picture (premultiplied RGBA, its own card and text).
            float4 pa = panel_tex.SampleGrad(smooth_, puv, px, py);
            c = pa.rgb + c * (1 - saturate(pa.a));
        }
    }
    return float4(c, 1);
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float2 uv = v.uv;
    if (theatre_c.w > 0) return theatre_ps(uv);
    float tmax = k / zmin;
    float hi = tmax;
    float found = 0;
    float behind = -1;
    // From the largest shift down: the first source pixel whose own shift reaches this pixel is the
    // nearest surface seen here; then bisect between it and the last miss.
    [loop] for (uint i = 0; i <= steps; i++) {
        float t = tmax * (1.0 - (float)i / (float)steps);
        if (M(uv + float2(dir * t, 0)) >= t) {
            float lo = t;
            [unroll] for (int j = 0; j < 5; j++) {
                float mid = 0.5 * (lo + hi);
                if (M(uv + float2(dir * mid, 0)) >= mid) lo = mid; else hi = mid;
            }
            found = lo;
            // The surface found moves past this pixel by more than `hole`: this pixel was hidden
            // behind it in the centre view. Fill from the background side (the last miss), so the
            // hole repeats the background at the edge instead of stretching the nearer surface.
            if (hole > 0 && M(uv + float2(dir * lo, 0)) - lo > hole) behind = hi;
            break;
        }
        hi = t;
    }
    float2 src = uv + float2(dir * (behind >= 0 ? behind : found), 0);
    float3 c = scene.SampleLevel(smooth_, src, 0).rgb;
    if (behind >= 0) {
        // A disocclusion: a soft fill from the background side (4 samples stepping away from the edge, spread over
        // a few rows), not one edge pixel repeated (horizontal streaks).
        float3 acc = 0;
        [unroll] for (int j = 0; j < 4; j++) {
            float2 p = uv + float2(dir * (behind + (j + 0.5) * hole * 2.0), (j - 1.5) * hole * 0.8);
            acc += scene.SampleLevel(smooth_, p, 0).rgb;
        }
        c = acc * 0.25;
    }
    if (debug == 1) c = saturate(Z(src) / 50.0).xxx;
    if (hands > 0) {
        // Session 28: hands with fingers, arms, the pistol and the steering wheel: this eye pixel's ray against the
        // capsules of each group whose bounding sphere it meets; drawn where nearer than the scene seen here.
        float2 ndc = float2(uv.x * 2 - 1, 1 - uv.y * 2);
        float3 ro = float3(eye_x, 0, 0);
        float3 rd = normalize(float3(ndc.x * tanx, ndc.y * tany, -1));
        float best = 1e9;
        float3 bn = 0;
        float mat = 0;
        [loop] for (uint g = 0; g < 8; g++) {
            uint n = ranges[g].y;
            if (n == 0) continue;
            float3 oc = ro - bounds[g].xyz;
            float bb = dot(oc, rd), cc = dot(oc, oc) - bounds[g].w * bounds[g].w;
            if (cc > 0 && (bb > 0 || bb * bb - cc < 0)) continue;
            [loop] for (uint i = ranges[g].x; i < ranges[g].x + n; i++) {
                float4 A = shapes[2 * i], B = shapes[2 * i + 1];
                float t = capsule(ro, rd, A.xyz, B.xyz, A.w);
                if (t > 0.06 && t < best) {
                    best = t;
                    float3 p = ro + rd * t, ba = B.xyz - A.xyz;
                    float hh = saturate(dot(p - A.xyz, ba) / max(dot(ba, ba), 1e-8));
                    bn = normalize(p - (A.xyz + ba * hh));
                    mat = B.w;
                }
            }
        }
        // Drawn where nearer than the scene, and over the player's own first-person body and a car's cockpit (scene
        // nearer than `skin.w` m: the title draws Jason's arms there, which would hide the hands you move).
        if (best < 1e8 && (best * -rd.z < Z(src) || Z(src) < skin.w)) {
            // The scene's brightness lights them (5 samples), so hands are not bright at night.
            float3 amb = 0;
            amb += scene.SampleLevel(smooth_, float2(0.5, 0.5), 0).rgb;
            amb += scene.SampleLevel(smooth_, float2(0.2, 0.3), 0).rgb;
            amb += scene.SampleLevel(smooth_, float2(0.8, 0.3), 0).rgb;
            amb += scene.SampleLevel(smooth_, float2(0.25, 0.8), 0).rgb;
            amb += scene.SampleLevel(smooth_, float2(0.75, 0.8), 0).rgb;
            float lum = clamp(dot(amb * 0.2, float3(0.3, 0.55, 0.15)) * 1.7, 0.22, 1.1);
            float3 albedo = skin.rgb;
            float spec = 0.08;
            if (mat > 1.5 && mat < 2.5) albedo = skin.rgb * 1.06;
            else if (mat > 2.5 && mat < 3.5) { albedo = float3(0.075, 0.075, 0.085); spec = 0.5; }
            else if (mat > 3.5) { albedo = float3(0.05, 0.048, 0.05); spec = 0.2; }
            float3 L = normalize(float3(0.3, 0.8, 0.5));
            float ndl = saturate(dot(bn, L));
            float wrap = saturate((dot(bn, L) + 0.5) / 1.5);
            float facing = saturate(dot(bn, -rd));
            float3 h = normalize(L - rd);
            float sp = pow(saturate(dot(bn, h)), 32) * spec;
            c = (albedo * (0.35 + 0.75 * wrap + 0.25 * ndl) + sp) * lum + pow(1 - facing, 4) * 0.06 * lum;
        }
    }
    float2 ndc2 = float2(uv.x * 2 - 1, 1 - uv.y * 2);
    float3 ro2 = float3(eye_x, 0, 0);
    float3 rd2 = normalize(float3(ndc2.x * tanx, ndc2.y * tany, -1));
    if (laser_o.w > 0) {
        // The laser (session 33 polish): a thin beam from the muzzle that fades out with distance (6 m), and a small dot
        // where the beam meets the scene (its radius grows with the distance: a constant angle, ~2 mrad). w = 2: the dot
        // only. The aim's hit readback below keeps the session 28 size (the aim must not change with the look).
        float3 O = laser_o.xyz, D = laser_d.xyz, w0 = ro2 - O;
        float b = dot(rd2, D), d = dot(rd2, w0), e = dot(D, w0);
        float den = max(1.0 - b * b, 1e-6);
        float sr = (b * e - d) / den, sl = (e - b * d) / den;
        float zs = Z(src);
        if (laser_o.w < 1.5 && sl > 0.04 && sr > 0) {
            float dist = length(ro2 + rd2 * sr - (O + D * sl));
            float rad = 0.0011 + sl * 0.0008;
            float fade = exp(-sl / 6.0);
            if (dist < rad && sr * -rd2.z < zs) c = lerp(c, float3(1.0, 0.16, 0.10), 0.7 * fade * (1.0 - dist / rad));
        }
        float3 P = ro2 + rd2 * (zs / max(-rd2.z, 1e-4));
        float s2 = dot(P - O, D);
        if (s2 > 0.08 && zs < 5e5) {
            float dd = length(P - (O + D * s2));
            float rr = 0.0025 + s2 * 0.0022;
            float rg = rr * 2.2;
            if (dd < rg) c = lerp(c, float3(1.0, 0.25, 0.2), 0.22 * (1.0 - dd / rg));
            if (dd < rr) c = lerp(c, float3(1.0, 0.30, 0.25), saturate(1.4 * (1.0 - dd / rr)));
            // The hit for the aim: not the player's own first-person arms/gun near the hand (in the scene's depth too).
            float rh = 0.008 + s2 * 0.005;
            if (dd < rh * 0.5 && s2 > 1.2) { uint was; hitbuf.InterlockedMin(0, asuint(s2), was); }
        }
    }
    // Session 32: the scene dimmed behind the weapon wheel (comfort.y): the title blurs it with colour fringes.
    c *= 1.0 - saturate(comfort.y);
    if (has_over != 0 && hud_c.w > 0) {
        // Session 32: the interface on its panel (the eye ray against the panel's plane: true stereo at its distance).
        float3 U = hud_u.xyz, V = hud_v.xyz, n = cross(U, V);
        float dn = dot(rd2, n);
        float t = abs(dn) > 1e-7 ? dot(hud_c.xyz - ro2, n) / dn : -1;
        float3 q = ro2 + rd2 * t - hud_c.xyz;
        float2 l = float2(dot(q, U) / dot(U, U), dot(q, V) / dot(V, V));
        float2 huv = float2(l.x * 0.5 + 0.5, 0.5 - l.y * 0.5);
        float2 gx = ddx(huv), gy = ddy(huv);
        if (t > 0 && all(abs(l) <= 1)) {
            float4 o = over.SampleGrad(smooth_, huv, gx, gy);
            c = saturate(o.rgb + c * (1 - saturate(o.a)));
        }
    } else if (has_over != 0) {
        float hs = hud_z > 0 ? k / hud_z : 0;
        float2 huv = (uv + float2(dir * hs, 0) - 0.5) / max(hud_scale, 0.1) + 0.5;
        float4 o = over.SampleLevel(smooth_, huv, 0);
        if (any(huv < 0) || any(huv > 1)) o = 0;
        c = saturate(o.rgb + c * (1 - saturate(o.a)));
    }
    // Session 32: the radius as the headset sees it (tangents; ~1.3 = an Index's edge), not the eye image's uv (the image
    // covers the title's 16:9 picture, far wider than the lenses: the old uv vignette hardly reached the visible part).
    float rt = length(rd2.xy / max(-rd2.z, 1e-3)) / 1.3;
    if (vignette > 0) {
        c *= 1.0 - vignette * smoothstep(0.45, 1.05, rt);
    }
    if (comfort.x > 0) {
        // The comfort blink: a tunnel that closes to black (fade 1).
        float lim = lerp(1.7, -0.3, saturate(comfort.x));
        c *= 1.0 - smoothstep(lim - 0.35, lim, rt);
    }
    if (panel_c.w > 0) {
        // The controls panel: the eye ray against its plane; dark glass with the text over it, on top of everything.
        float3 U = panel_u.xyz, V = panel_v.xyz, n = cross(U, V);
        float dn = dot(rd2, n);
        float t = abs(dn) > 1e-7 ? dot(panel_c.xyz - ro2, n) / dn : -1;
        float3 q = ro2 + rd2 * t - panel_c.xyz;
        float2 l = float2(dot(q, U) / dot(U, U), dot(q, V) / dot(V, V));
        float2 puv = float2(l.x * 0.5 + 0.5, 0.5 - l.y * 0.5);
        float2 gx = ddx(puv), gy = ddy(puv);
        if (t > 0 && all(abs(l) <= 1)) {
            // Session 33 `ui`: the menu / wrist card picture (premultiplied RGBA), over everything.
            float4 pa = panel_tex.SampleGrad(smooth_, puv, gx, gy);
            c = pa.rgb + c * (1 - saturate(pa.a));
        }
    }
    return float4(c, 1);
}
"#;

/// Session 32: the spectator view for the window (recordings, people watching): from the left eye, a 16:9 view of
/// `VICTORY_VR_SPECTATOR_FOV` (90) degrees across, its orientation the head's, smoothed and level (no roll), so head
/// shake does not show; drawn by turning each window pixel's ray into the eye image (rotation only).
const SPECTATOR: &str = r#"
#define RS "DescriptorTable(SRV(t0)), RootConstants(num32BitConstants=8, b0), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_BORDER, addressV=TEXTURE_ADDRESS_BORDER, borderColor=STATIC_BORDER_COLOR_OPAQUE_BLACK)"
Texture2D<float4> eye : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) {
    float4 q;       // spectator view -> eye view (x, y, z, w)
    float tsx;      // the spectator's tangents of the half field of view
    float tsy;
    float tex;      // the eye image's
    float tey;
};
struct V { float4 at : SV_Position; float2 uv : TEXCOORD0; };
[RootSignature(RS)]
V vs(uint id : SV_VertexID) {
    V v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.at = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float2 ndc = float2(v.uv.x * 2 - 1, 1 - v.uv.y * 2);
    float3 d = float3(ndc.x * tsx, ndc.y * tsy, -1);
    float3 t = 2.0 * cross(q.xyz, d);
    float3 e = d + q.w * t + cross(q.xyz, t);
    if (e.z >= -1e-4) return float4(0, 0, 0, 1);
    float2 p = e.xy / -e.z;
    float2 uv = float2(p.x / tex * 0.5 + 0.5, 0.5 - p.y / tey * 0.5);
    return float4(eye.SampleLevel(smp, uv, 0).rgb, 1);
}
"#;

/// Session 32: `VICTORY_VR_WHEEL_FREEZE` (default 1): the picture frozen behind the weapon wheel.
/// Session 32: default on only while the title's screen blur is kept (`VICTORY_VR_SCREEN_BLUR=1`): with its composites
/// dropped (the default) the world behind the wheel is sharp and stays live.
pub(crate) fn wheel_freeze_on() -> bool {
    static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *O.get_or_init(|| {
        std::env::var("VICTORY_VR_WHEEL_FREEZE")
            .map_or(!super::screen_blur_dropped(), |v| !matches!(v.trim(), "0" | "off"))
    })
}

/// Session 32: what the window shows in VR (`VICTORY_VR_MIRROR`): `spectator` (default), `eye` (the left eye as drawn,
/// for checks), `flat` (the title's own picture: sessions 26-31's default).
pub(crate) fn mirror_mode() -> u8 {
    // s33 `ui`: live (the menu's View page; 0 flat, 1 left eye, 2 spectator).
    super::settings::choice(super::settings::MIRROR) as u8
}

/// The spectator's orientation (smoothed), the last picture's time.
static SPECTATOR_Q: Mutex<Option<([f32; 4], std::time::Instant)>> = Mutex::new(None);

fn spectator_q(head: [f32; 4]) -> [f32; 4] {
    let rot = super::xr::rotate;
    // Level: yaw and pitch of the head's forward, no roll.
    let level = |q: [f32; 4]| -> [f32; 4] {
        let f = rot(q, [0.0, 0.0, -1.0]);
        let yaw = (-f[0]).atan2(-f[2]);
        let pitch = f[1].clamp(-1.0, 1.0).asin();
        let (sy, cy) = (yaw * 0.5).sin_cos();
        let (sp, cp) = (pitch * 0.5).sin_cos();
        // about y (yaw) then about x (pitch)
        [cy * sp, sy * cp, -sy * sp, cy * cp]
    };
    let target = level(head);
    let now = std::time::Instant::now();
    let tau = env_f32("VICTORY_VR_SPECTATOR_SMOOTH", 0.25).max(0.0);
    let mut g = SPECTATOR_Q.lock().unwrap_or_else(|e| e.into_inner());
    let q = match *g {
        Some((q0, t)) if tau > 0.0 => {
            let dt = now.duration_since(t).as_secs_f32().min(0.2);
            let k = 1.0 - (-dt / tau).exp();
            let mut b = target;
            if (0..4).map(|i| q0[i] * b[i]).sum::<f32>() < 0.0 {
                b = b.map(|v| -v);
            }
            let m: [f32; 4] = std::array::from_fn(|i| q0[i] + k * (b[i] - q0[i]));
            let l = m.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
            level(m.map(|v| v / l))
        }
        _ => target,
    };
    *g = Some((q, now));
    q
}

/// Session 28: one slot of the extra constants (b1): laser, panel, the hands' groups and capsules (4 KiB).
const EXTRA_SLOT: usize = 4096;
/// Session 28: readback slots of the laser hit; a slot is read HIT_LAG pictures after its copy was recorded.
const HIT_RING: usize = 16;
const HIT_LAG: usize = 8;
const EXTRA_FLOATS: usize = 88 + 8 * super::hands::MAX + 12 + 16;
/// Session 32: the interface panel (12 floats) and the comfort values (4), after the theatre.
const HUD_AT: usize = THEATRE_AT + 12;
/// Session 30: where the theatre's screen goes in the extra constants (after the shapes).
const THEATRE_AT: usize = 88 + 8 * super::hands::MAX;
const _: () = assert!(EXTRA_FLOATS * 4 <= EXTRA_SLOT);

fn env_f32(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointers are ours.
    let r = unsafe { D3DCompile(source.as_ptr().cast(), source.len(), s!("vr"), None, None, entry, target, 0, 0, &mut code, Some(&mut errors)) };
    if let Err(e) = r {
        let msg = errors.map(|b| unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned()
        });
        tracing::warn!(error = %e, ?msg, "VR: shader not compiled");
        return Err(e);
    }
    code.ok_or_else(windows::core::Error::empty)
}

fn bytecode(b: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    // SAFETY: the blob outlives the pipeline creation.
    unsafe { D3D12_SHADER_BYTECODE { pShaderBytecode: b.GetBufferPointer(), BytecodeLength: b.GetBufferSize() } }
}

fn texture(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> windows::core::Result<ID3D12Resource> {
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            desc,
            state,
            None,
            &mut made,
        )?;
    }
    made.ok_or_else(windows::core::Error::empty)
}

fn tex2d(w: u64, h: u32, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: w,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    }
}

fn barrier(r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer, valid for the barrier's recording.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    }
}

fn srv(device: &ID3D12Device, r: &ID3D12Resource, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    // SAFETY: a live texture and a slot of our heap.
    unsafe {
        device.CreateShaderResourceView(
            r,
            Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
            }),
            at,
        )
    }
}

/// The SRV format reading the depth plane of a depth texture's (typeless or depth) format.
fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM => DXGI_FORMAT_R16_UNORM,
        _ => return None,
    })
}

/// A view format for a colour texture's (maybe typeless) format.
fn colour_view(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        f => f,
    }
}

// ------------------------------------------------------------------------------------------------

/// A frame's depth as the title gave it to its upscaler (larp's copy, `crate::dlssfg`): the copy
/// (in NON_PIXEL_SHADER_RESOURCE between lists), render size, near, far, vertical FOV (radians),
/// reversed Z.
#[derive(Clone)]
pub(crate) struct Depth {
    pub(crate) texture: ID3D12Resource,
    pub(crate) render: [u32; 2],
    pub(crate) near: f32,
    pub(crate) far: f32,
    pub(crate) vfov: f32,
    pub(crate) inverted: bool,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Depth {}

/// The newest submitted frame's depth, until its present takes it.
static SUBMITTED: Mutex<Option<Depth>> = Mutex::new(None);

pub(crate) fn depth_submitted(d: Depth) {
    *SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
}

/// What the eyes of a presented frame are drawn from.
#[derive(Clone)]
struct Frame {
    number: u64,
    depth: Depth,
    pose: Option<Posef>,
    /// The frame before's pose (generated pictures lie between the two).
    before: Option<Posef>,
    /// The ring slot its linear depth is in, once made.
    linear: Option<usize>,
}
// SAFETY: as above.
unsafe impl Send for Frame {}

static CURRENT: Mutex<Option<Frame>> = Mutex::new(None);

/// At the title's present of `frame` (its thread, before anything of the frame is shown).
pub(crate) fn frame_presented(frame: u64) {
    let pose = super::cam::presented(frame);
    let depth = SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let before = cur.as_ref().and_then(|c| c.pose);
    match depth {
        Some(depth) => *cur = Some(Frame { number: frame, depth, pose, before, linear: None }),
        // No new depth (a frame without the upscaler, menus): keep the last one, new pose.
        None => {
            if let Some(c) = cur.as_mut() {
                c.number = frame;
                c.before = c.pose;
                c.pose = pose;
            }
        }
    }
}

const RING: usize = 4;
const HEAPS: usize = 24;
const READ: D3D12_RESOURCE_STATES =
    D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);

/// Session 33 `ui`: the interface picture's texture and its upload buffers (a ring of 4).
struct PanelTex {
    tex: ID3D12Resource,
    version: u64,
    w: u32,
    h: u32,
    levels: u16,
    ring: Vec<ID3D12Resource>,
}

struct Passes {
    lin_root: ID3D12RootSignature,
    lin_pso: ID3D12PipelineState,
    warp_root: ID3D12RootSignature,
    warp: Option<(DXGI_FORMAT, ID3D12PipelineState)>,
    /// Session 32: the spectator pass (root signature; pipeline by format).
    spec_root: ID3D12RootSignature,
    spec: Vec<(DXGI_FORMAT, ID3D12PipelineState)>,
    /// Session 32: the picture and its linear depth frozen while the weapon wheel is open (scene, depth, the pose and
    /// the depth's uv scale they were taken with); `frozen_live`: the copies hold the current opening's picture.
    frozen: Option<(ID3D12Resource, ID3D12Resource, Option<Posef>, [f32; 2])>,
    frozen_live: bool,
    heaps: Vec<ID3D12DescriptorHeap>,
    next_heap: usize,
    step: usize,
    linear: Vec<Option<(ID3D12Resource, [u32; 2])>>,
    next_linear: usize,
    /// The eye textures (left in COPY_DEST between uses) and their description.
    eyes: Option<([ID3D12Resource; 2], D3D12_RESOURCE_DESC)>,
    /// Our copies of the title's picture and interface plane (plain presents), in READ at rest.
    copies: [Option<ID3D12Resource>; 2],
    /// Session 27: the extra constants (laser, panel), a ring of 256-byte slots in an upload buffer (mapped).
    extra: Option<(ID3D12Resource, usize)>,
    next_extra: usize,
    /// The controls panel's picture (READ once uploaded) and its upload buffer (kept); uploaded = recorded.
    panel: Option<PanelTex>,
    /// Session 28: the laser's hit (a 4-byte UAV, an upload buffer with its clear value, a readback ring mapped) and
    /// the next ring slot.
    hit: Option<(ID3D12Resource, ID3D12Resource, ID3D12Resource, usize)>,
    next_hit: usize,
}
// SAFETY: D3D12 objects are free-threaded; the mutex serialises use.
unsafe impl Send for Passes {}

static PASSES: Mutex<Option<Passes>> = Mutex::new(None);
static RECORDED: AtomicU64 = AtomicU64::new(0);

impl Passes {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let cs = compile(LINEAR, s!("cs"), s!("cs_5_1"))?;
        let lin_root = super::rootstring::make(device, LINEAR)?;
        let warp_root = super::rootstring::make(device, WARP)?;
        let spec_root = super::rootstring::make(device, SPECTATOR)?;
        // SAFETY: plain creation with live blobs.
        unsafe {
            let lin_pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&lin_root),
                CS: bytecode(&cs),
                ..Default::default()
            })?;
            let mut heaps = Vec::new();
            for _ in 0..HEAPS {
                heaps.push(device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 9,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?);
            }
            Ok(Passes {
                lin_root,
                lin_pso,
                warp_root,
                warp: None,
                spec_root,
                spec: Vec::new(),
                frozen: None,
                frozen_live: false,
                heaps,
                next_heap: 0,
                step: device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize,
                linear: vec![None; RING],
                next_linear: 0,
                eyes: None,
                copies: [None, None],
                extra: None,
                next_extra: 0,
                panel: None,
                hit: None,
                next_hit: 0,
            })
        }
    }

    fn warp_pso(&mut self, device: &ID3D12Device, format: DXGI_FORMAT) -> windows::core::Result<ID3D12PipelineState> {
        if let Some((f, p)) = &self.warp
            && *f == format
        {
            return Ok(p.clone());
        }
        let (vs, ps) = (compile(WARP, s!("vs"), s!("vs_5_1"))?, compile(WARP, s!("ps"), s!("ps_5_1"))?);
        // SAFETY: plain creation with live blobs.
        let pso: ID3D12PipelineState = unsafe {
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.warp_root),
                VS: bytecode(&vs),
                PS: bytecode(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            device.CreateGraphicsPipelineState(&desc)?
        };
        self.warp = Some((format, pso.clone()));
        Ok(pso)
    }

    fn spec_pso(&mut self, device: &ID3D12Device, format: DXGI_FORMAT) -> windows::core::Result<ID3D12PipelineState> {
        if let Some((_, p)) = self.spec.iter().find(|(f, _)| *f == format) {
            return Ok(p.clone());
        }
        let (vs, ps) = (compile(SPECTATOR, s!("vs"), s!("vs_5_1"))?, compile(SPECTATOR, s!("ps"), s!("ps_5_1"))?);
        // SAFETY: plain creation with live blobs.
        let pso: ID3D12PipelineState = unsafe {
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.spec_root),
                VS: bytecode(&vs),
                PS: bytecode(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            device.CreateGraphicsPipelineState(&desc)?
        };
        self.spec.push((format, pso.clone()));
        Ok(pso)
    }

    /// Session 28: the laser-hit buffers, made once: (uav in UNORDERED_ACCESS, clear source, readback ring, its map).
    fn hit_buffers(&mut self, device: &ID3D12Device) -> Option<(ID3D12Resource, ID3D12Resource, ID3D12Resource, usize)> {
        if self.hit.is_none() {
            let buf = |heap: D3D12_HEAP_TYPE, size: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES| {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: flags,
                    ..Default::default()
                };
                let mut made: Option<ID3D12Resource> = None;
                // SAFETY: plain creation.
                unsafe {
                    device
                        .CreateCommittedResource(
                            &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            state,
                            None,
                            &mut made,
                        )
                        .ok()?;
                }
                made
            };
            let uav = buf(D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
            let init = buf(D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let back = buf(D3D12_HEAP_TYPE_READBACK, (HIT_RING * 256) as u64, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
            // SAFETY: mapped CPU memory of our buffers (upload: written once; readback: kept mapped, read later).
            unsafe {
                let mut at = std::ptr::null_mut();
                init.Map(0, None, Some(&mut at)).ok()?;
                *(at as *mut u32) = f32::MAX.to_bits();
                init.Unmap(0, None);
                let mut rb = std::ptr::null_mut();
                back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: HIT_RING * 256 }), Some(&mut rb)).ok()?;
                for i in 0..HIT_RING {
                    *((rb as usize + i * 256) as *mut u32) = f32::MAX.to_bits();
                }
                self.hit = Some((uav, init, back, rb as usize));
            }
        }
        self.hit.clone()
    }

    /// Session 27: a slot of the extra constants (256 bytes, mapped) and its GPU address. A ring of 64: a slot is
    /// written again 32 pictures later (a picture uses two), long after the list that read it ran.
    fn extra_slot(&mut self, device: &ID3D12Device) -> Option<(u64, *mut u8)> {
        const SLOTS: usize = 64;
        const SLOT: usize = EXTRA_SLOT;
        if self.extra.is_none() {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: (SLOTS * SLOT) as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation; the buffer stays mapped for its life (upload heap).
            unsafe {
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                        None,
                        &mut made,
                    )
                    .ok()?;
                let b = made?;
                let mut at = std::ptr::null_mut();
                b.Map(0, None, Some(&mut at)).ok()?;
                self.extra = Some((b, at as usize));
            }
        }
        let (b, at) = self.extra.as_ref()?;
        let n = self.next_extra;
        self.next_extra = (n + 1) % SLOTS;
        // SAFETY: a live buffer.
        let va = unsafe { b.GetGPUVirtualAddress() };
        Some((va + (n * SLOT) as u64, (at + n * SLOT) as *mut u8))
    }

    /// Session 33 `ui`: the interface picture (premultiplied RGBA, mips made in `ui.rs`). Uploaded when its version
    /// changes (the menu moves, a setting changes, the wrist card's context changes): a copy in `list` between two
    /// barriers. Upload buffers are kept (a ring of 4) so one still read by the GPU is never freed.
    fn panel(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList) -> Option<ID3D12Resource> {
        let pic = super::ui::picture()?;
        let same = self.panel.as_ref().is_some_and(|p| p.w == pic.w && p.h == pic.h && p.levels as usize == pic.levels.len());
        if self.panel.as_ref().is_some_and(|p| p.version == pic.version) {
            return self.panel.as_ref().map(|p| p.tex.clone());
        }
        let levels = pic.levels.len() as u16;
        let mut desc = tex2d(u64::from(pic.w), pic.h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
        desc.MipLevels = levels;
        let (tex, was_read) = match self.panel.take() {
            Some(p) if same => (p.tex, true),
            _ => {
                let t = texture(device, &desc, D3D12_RESOURCE_STATE_COPY_DEST).ok()?;
                (t, false)
            }
        };
        let mut feet = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); levels as usize];
        let mut total = 0u64;
        // SAFETY: outputs for `levels` subresources.
        unsafe { device.GetCopyableFootprints(&desc, 0, u32::from(levels), 0, Some(feet.as_mut_ptr()), None, None, Some(&mut total)) };
        let bdesc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: total,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut up: Option<ID3D12Resource> = None;
        // SAFETY: plain creation; the mapped range is the buffer's (the rows copied are inside each level's footprint);
        // the list is open; the locations name live resources; the buffer is kept in the ring below.
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &bdesc,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut up,
                )
                .ok()?;
            let up = up?;
            let mut at = std::ptr::null_mut();
            up.Map(0, None, Some(&mut at)).ok()?;
            let at = at as *mut u8;
            let mut w = pic.w;
            for (f, px) in feet.iter().zip(&pic.levels) {
                let row = (w * 4) as usize;
                let rows = px.len() / row.max(1);
                for y in 0..rows {
                    std::ptr::copy_nonoverlapping(px.as_ptr().add(y * row), at.add(f.Offset as usize + y * f.Footprint.RowPitch as usize), row);
                }
                w = (w / 2).max(1);
            }
            up.Unmap(0, None);
            if was_read {
                list.ResourceBarrier(&[barrier(&tex, READ, D3D12_RESOURCE_STATE_COPY_DEST)]);
            }
            for (i, f) in feet.iter().enumerate() {
                let dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&tex),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
                };
                let src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&up),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *f },
                };
                list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            }
            list.ResourceBarrier(&[barrier(&tex, D3D12_RESOURCE_STATE_COPY_DEST, READ)]);
            let mut ring = self.panel.take().map(|p| p.ring).unwrap_or_default();
            ring.push(up);
            while ring.len() > 4 {
                ring.remove(0);
            }
            self.panel = Some(PanelTex { tex: tex.clone(), version: pic.version, w: pic.w, h: pic.h, levels, ring });
        }
        Some(tex)
    }

    fn heap(&mut self) -> ID3D12DescriptorHeap {
        let h = self.heaps[self.next_heap].clone();
        self.next_heap = (self.next_heap + 1) % HEAPS;
        h
    }
}

/// What a picture of ours to show is, for [`record`].
pub(crate) enum Picture {
    /// The title's own frame (`t` = 1: its pose).
    Real,
    /// A generated picture `t` of the way from the frame before to this one.
    Generated(f32),
}

/// Whether eyes are drawn at presents: a headset session runs.
pub(crate) fn wanted() -> bool {
    super::xr::active()
}

/// Plain presents: copies the title's picture (`shown`) and its interface plane (`over`, the first
/// plane laid over, if any) into textures of ours (brackets around the title's layouts), then
/// [`record`] from those. In `list` (open; the caller sends it and then calls
/// `super::xr::submitted`).
pub(crate) fn record_plain(
    host: &crate::host::Host,
    list: &ID3D12GraphicsCommandList,
    shown: &crate::resource::HostTexture,
    over: Option<(&crate::resource::HostTexture, DXGI_FORMAT)>,
    format: DXGI_FORMAT,
    mirror: Option<&ID3D12Resource>,
) -> bool {
    if !wanted() {
        return false;
    }
    let device = &host.device;
    let mut guard = PASSES.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        match Passes::new(device) {
            Ok(p) => *guard = Some(p),
            Err(_) => return false,
        }
    }
    let Some(p) = guard.as_mut() else { return false };
    let mut ours = [None, None];
    for (i, src) in [Some(&shown.texture), over.map(|o| &o.0.texture)].into_iter().enumerate() {
        let Some(src) = src else { continue };
        // SAFETY: a live texture.
        let mut d = unsafe { src.GetDesc() };
        d.Alignment = 0;
        d.Flags = D3D12_RESOURCE_FLAG_NONE;
        // SAFETY: a live texture.
        if p.copies[i].as_ref().is_none_or(|c| unsafe { c.GetDesc() } != d) {
            p.copies[i] = texture(device, &d, READ).ok();
        }
        ours[i] = p.copies[i].clone();
    }
    let Some(scene) = ours[0].clone() else { return false };
    // SAFETY: an open list; the title's textures bracketed to a copy's read; ours at rest in READ.
    unsafe {
        let (mut read, mut unread) = crate::barriers::bracket(shown, crate::barriers::ACCESS_COPY_SOURCE);
        if let Some((o, _)) = over {
            let (a, b) = crate::barriers::bracket(o, crate::barriers::ACCESS_COPY_SOURCE);
            read.extend(a);
            unread.extend(b);
        }
        crate::barriers::record_textures(list, &read);
        list.ResourceBarrier(&[barrier(&scene, READ, D3D12_RESOURCE_STATE_COPY_DEST)]);
        list.CopyResource(&scene, &shown.texture);
        list.ResourceBarrier(&[barrier(&scene, D3D12_RESOURCE_STATE_COPY_DEST, READ)]);
        if let (Some((o, _)), Some(c)) = (over, &ours[1]) {
            list.ResourceBarrier(&[barrier(c, READ, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyResource(c, &o.texture);
            list.ResourceBarrier(&[barrier(c, D3D12_RESOURCE_STATE_COPY_DEST, READ)]);
        }
        crate::barriers::record_textures(list, &unread);
    }
    let over_view = match (over, &ours[1]) {
        (Some((_, f)), Some(c)) => Some((c.clone(), f)),
        _ => None,
    };
    drop(guard);
    record(
        host,
        list,
        (&scene, format),
        over_view.as_ref().map(|(c, f)| (c, *f)),
        format,
        Picture::Real,
        mirror.map(|b| (b, D3D12_RESOURCE_STATE_COPY_DEST)),
    )
}

/// Draws both eyes from `scene` (ours, readable by pixel shaders: READ or PICTURE_REST) and
/// `over` (ours, the same), with the current frame's linear depth (made here at its first use),
/// hands them to the XR thread (`super::xr::record`), and copies the left eye into `mirror` (in
/// `mirror_state`, put back; same size and format) if given. `format`: the eyes' format (the
/// picture's view format). False if nothing was done.
pub(crate) fn record(
    host: &crate::host::Host,
    list: &ID3D12GraphicsCommandList,
    scene: (&ID3D12Resource, DXGI_FORMAT),
    over: Option<(&ID3D12Resource, DXGI_FORMAT)>,
    format: DXGI_FORMAT,
    picture: Picture,
    mirror: Option<(&ID3D12Resource, D3D12_RESOURCE_STATES)>,
) -> bool {
    if !wanted() {
        return false;
    }
    // Until the session runs (started by the first eyes handed over) no views are located: a
    // typical distance between the eyes meanwhile.
    let ipd = super::xr::ipd().unwrap_or(0.063);
    let device = &host.device;
    let frame = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(mut frame) = frame else { return false };
    let mut guard = PASSES.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        match Passes::new(device) {
            Ok(p) => *guard = Some(p),
            Err(_) => return false,
        }
    }
    let Some(p) = guard.as_mut() else { return false };
    // SAFETY: a live texture.
    let sd = unsafe { scene.0.GetDesc() };
    let (w, h) = (sd.Width as u32, sd.Height);
    // The eye textures: like the picture, render targets.
    let want = tex2d(u64::from(w), h, format, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    if p.eyes.as_ref().is_none_or(|(_, d)| *d != want) {
        match (texture(device, &want, D3D12_RESOURCE_STATE_COPY_DEST), texture(device, &want, D3D12_RESOURCE_STATE_COPY_DEST)) {
            (Ok(l), Ok(r)) => {
                tracing::info!(w, h, format = format.0, "VR: eye textures made");
                p.eyes = Some(([l, r], want));
            }
            _ => return false,
        }
    }
    let Ok(pso) = p.warp_pso(device, format) else { return false };
    let Some(([left, right], desc)) = p.eyes.clone() else { return false };
    let heap = p.heap();
    // SAFETY: our heap.
    let (cpu, gpu) = unsafe { (heap.GetCPUDescriptorHandleForHeapStart(), heap.GetGPUDescriptorHandleForHeapStart()) };
    let step = p.step;
    let at = |n: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + n * step };
    // Linear depth: once per presented frame, at its first picture.
    // SAFETY: a live texture.
    let dd = unsafe { frame.depth.texture.GetDesc() };
    let Some(dview) = depth_view(dd.Format) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!(format = dd.Format.0, "VR: depth format not known"));
        return false;
    };
    let size = [dd.Width as u32, dd.Height];
    let render = [frame.depth.render[0].clamp(1, size[0]), frame.depth.render[1].clamp(1, size[1])];
    let slot = match frame.linear {
        Some(s) if p.linear[s].as_ref().is_some_and(|(_, sz)| *sz == size) => s,
        _ => {
            let s = p.next_linear;
            p.next_linear = (s + 1) % RING;
            if p.linear[s].as_ref().is_none_or(|(_, sz)| *sz != size) {
                match texture(device, &tex2d(u64::from(size[0]), size[1], DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), READ) {
                    Ok(t) => p.linear[s] = Some((t, size)),
                    Err(_) => return false,
                }
            }
            let Some((lin, _)) = p.linear[s].clone() else { return false };
            let (near, far) = (frame.depth.near.min(frame.depth.far).max(1e-4), frame.depth.near.max(frame.depth.far));
            let infinite = !far.is_finite() || far > 1e7;
            let mode = u32::from(frame.depth.inverted) | (u32::from(infinite) << 1);
            // SAFETY: an open list; the depth copy at rest in NON_PIXEL_SHADER_RESOURCE (read here as it
            // is); our linear texture not read by a list in flight (a ring of four frames).
            unsafe {
                srv(device, &frame.depth.texture, dview, at(4));
                device.CreateUnorderedAccessView(
                    &lin,
                    None,
                    Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: DXGI_FORMAT_R32_FLOAT, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() }),
                    at(5),
                );
                list.ResourceBarrier(&[barrier(&lin, READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                list.SetDescriptorHeaps(&[Some(heap.clone())]);
                list.SetComputeRootSignature(&p.lin_root);
                list.SetPipelineState(&p.lin_pso);
                list.SetComputeRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (4 * p.step) as u64 });
                for (n, v) in [near.to_bits(), far.min(1e30).to_bits(), mode, 0].into_iter().enumerate() {
                    list.SetComputeRoot32BitConstant(1, v, n as u32);
                }
                list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
                list.ResourceBarrier(&[barrier(&lin, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, READ)]);
            }
            frame.linear = Some(s);
            if let Some(c) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
                && c.number == frame.number
            {
                c.linear = Some(s);
            }
            let n = RECORDED.load(Relaxed);
            if n == 0 {
                tracing::info!(near, far, vfov_deg = frame.depth.vfov.to_degrees(), mode, ?render, ?size, format = dd.Format.0, "VR: linear depth from the upscaler's depth");
            }
            s
        }
    };
    let Some((lin, _)) = p.linear[slot].clone() else { return false };
    let (wf, hf) = (w as f32, h as f32);
    super::play::set_picture_aspect(hf / wf.max(1.0));
    let p00 = 1.0 / ((frame.depth.vfov * 0.5).tan() * (wf / hf)).max(1e-3);
    let strength = env_f32("VICTORY_VR_DEPTH_SCALE", 1.0);
    let k = p00 * (ipd * 0.5 * strength) * 0.5;
    let zmin = env_f32("VICTORY_VR_DEPTH_ZMIN", 0.15);
    let hud = super::settings::num(super::settings::HUD_DEPTH);
    // `VICTORY_VR_HUD_SCALE` / `VICTORY_VR_WHEEL_SCALE`: session 28, `play::hud_scale` (per picture, smoothed).
    let steps = env_f32("VICTORY_VR_DEPTH_STEPS", 40.0).clamp(4.0, 256.0) as u32;
    let debug = u32::from(std::env::var("VICTORY_VR_DEPTH_DEBUG").is_ok_and(|v| v == "1"));
    let vignette = super::comfort::vignette();
    let hole = env_f32("VICTORY_VR_DEPTH_HOLE", 2.0) / wf.max(1.0);
    let dscale = [render[0] as f32 / size[0] as f32, render[1] as f32 / size[1] as f32];
    // The pose the eyes show: the frame's, or between the frame before's and it.
    let pose = match picture {
        Picture::Generated(t) => match (frame.before, frame.pose) {
            (Some(a), Some(b)) => Some(super::cam::blend(a, b, t)),
            (_, p) => p,
        },
        _ => frame.pose,
    };
    // Session 32: while the weapon wheel is open the eyes show the picture from just before it opened (the title blurs
    // the whole view then, with red/blue fringes; it slows the game too): copies of that picture and its depth, drawn
    // with the pose they were taken with (the headset's runtime turns it with the head); the wheel itself (the
    // interface plane) stays live on its panel. `VICTORY_VR_WHEEL_FREEZE=0`: off (the dim only).
    let mut scene_res: ID3D12Resource = scene.0.clone();
    let mut scene_fmt = scene.1;
    let mut lin = lin;
    let mut dscale = dscale;
    let mut pose = pose;
    let freeze = super::play::wheel_open() && wheel_freeze_on() && !super::play::theatre();
    if !freeze {
        p.frozen_live = false;
    } else {
        if !p.frozen_live {
            let fmt = colour_view(scene.1);
            let ok_scene = p.frozen.as_ref().is_some_and(|(t, _, _, _)| {
                // SAFETY: a live texture.
                let d = unsafe { t.GetDesc() };
                (d.Width, d.Height, d.Format) == (u64::from(w), h, fmt)
            });
            let ok_lin = p.frozen.as_ref().is_some_and(|(_, l, _, _)| {
                // SAFETY: a live texture.
                let d = unsafe { l.GetDesc() };
                (d.Width, d.Height) == (u64::from(size[0]), size[1])
            });
            if !(ok_scene && ok_lin) {
                p.frozen = match (
                    texture(device, &tex2d(u64::from(w), h, fmt, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET), READ),
                    texture(device, &tex2d(u64::from(size[0]), size[1], DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET), READ),
                ) {
                    (Ok(a), Ok(b)) => Some((a, b, None, dscale)),
                    _ => None,
                };
            }
            let pso_s = p.spec_pso(device, fmt).ok();
            let pso_l = p.spec_pso(device, DXGI_FORMAT_R32_FLOAT).ok();
            if let (Some((fs, fl, _, _)), Some(pso_s), Some(pso_l)) = (p.frozen.clone(), pso_s, pso_l) {
                // SAFETY: an open list; our copies at rest in READ; the picture and depth readable (READ); slots 7 and
                // 8 of this picture's heap are ours alone.
                unsafe {
                    srv(device, scene.0, fmt, at(7));
                    srv(device, &lin, DXGI_FORMAT_R32_FLOAT, at(8));
                    list.SetDescriptorHeaps(&[Some(heap.clone())]);
                    list.SetGraphicsRootSignature(&p.spec_root);
                    let id = [0f32, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0].map(f32::to_bits);
                    for (n, (t, pso, tw, th)) in [(&fs, &pso_s, w, h), (&fl, &pso_l, size[0], size[1])].into_iter().enumerate() {
                        list.ResourceBarrier(&[barrier(t, READ, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                        let rtv = host.rtv(0, Some(t), None);
                        list.OMSetRenderTargets(1, Some(&rtv), false, None);
                        list.SetPipelineState(pso);
                        list.SetGraphicsRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + ((7 + n) * step) as u64 });
                        list.SetGraphicsRoot32BitConstants(1, 8, id.as_ptr().cast(), 0);
                        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                        list.RSSetViewports(&[D3D12_VIEWPORT { Width: tw as f32, Height: th as f32, MaxDepth: 1.0, ..Default::default() }]);
                        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: tw as i32, bottom: th as i32 }]);
                        list.DrawInstanced(3, 1, 0, 0);
                        list.ResourceBarrier(&[barrier(t, D3D12_RESOURCE_STATE_RENDER_TARGET, READ)]);
                    }
                }
                if let Some(f) = p.frozen.as_mut() {
                    f.2 = pose;
                    f.3 = dscale;
                }
                p.frozen_live = true;
                tracing::info!("VR: weapon wheel: the picture frozen behind it");
            }
        }
        if p.frozen_live
            && let Some((fs, fl, fp, fd)) = p.frozen.clone()
        {
            scene_fmt = colour_view(scene.1);
            scene_res = fs;
            lin = fl;
            dscale = fd;
            pose = fp.or(pose);
        }
    }
    // Virtual hands (session 26), in the space of the pose this picture shows.
    // Session 30, the theatre: the eye images cover the headset's FOV (the layer's), the title's picture goes on a screen.
    let theatre = pose.and_then(super::play::theatre_screen);
    let vfov = match (theatre, super::xr::hmd_vfov_deg()) {
        (Some(_), Some(h)) => h.to_radians(),
        _ => frame.depth.vfov,
    };
    let tany = (vfov * 0.5).tan();
    let tanx = tany * (wf / hf);
    let shapes = pose.map(super::hands::shapes).filter(|s| !s.caps.is_empty());
    // Session 27: the laser sight and the controls panel, in the same space. Session 33 `ui`: the menu's plane when open.
    let laser = pose.and_then(super::play::laser).filter(|_| theatre.is_none());
    let panel = pose.and_then(|p| super::ui::plane(p).or_else(|| super::play::panel(p)));
    let panel_tex = if panel.is_some() { p.panel(device, list) } else { None };
    let mut extra = vec![0f32; EXTRA_FLOATS];
    if let Some((o, d)) = laser {
        extra[0..3].copy_from_slice(&o);
        // Session 33: w = 1 beam and dot, 2 dot only (`VICTORY_VR_LASER_STYLE=dot`).
        extra[3] = if super::play::laser_dot_only() { 2.0 } else { 1.0 };
        extra[4..7].copy_from_slice(&d);
    }
    if let (Some([c, u, v]), Some(_)) = (panel, &panel_tex) {
        extra[8..11].copy_from_slice(&c);
        extra[11] = 1.0;
        extra[12..15].copy_from_slice(&u);
        extra[16..19].copy_from_slice(&v);
    }
    if let Some(sh) = &shapes {
        // bounds at float 20, ranges (uints) at 52, skin at 84, capsules from 88.
        for (g, (b, r)) in sh.groups.iter().enumerate() {
            extra[20 + 4 * g..24 + 4 * g].copy_from_slice(b);
            extra[52 + 4 * g] = f32::from_bits(r[0]);
            extra[53 + 4 * g] = f32::from_bits(r[1]);
        }
        extra[84..87].copy_from_slice(&super::hands::skin());
        extra[87] = env_f32("VICTORY_VR_HANDS_OVER", 0.65);
        for (i, cap) in sh.caps.iter().take(super::hands::MAX).enumerate() {
            extra[88 + 8 * i..96 + 8 * i].copy_from_slice(cap);
        }
    }
    if let Some([c, u, v]) = theatre {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) % 3000 == 0 {
            tracing::info!(?c, ?u, ?v, tanx, tany, w, h, "VR: theatre screen in the view (centre, half axes; m)");
        }
        extra[THEATRE_AT..THEATRE_AT + 3].copy_from_slice(&c);
        extra[THEATRE_AT + 3] = 1.0;
        extra[THEATRE_AT + 4..THEATRE_AT + 7].copy_from_slice(&u);
        extra[THEATRE_AT + 8..THEATRE_AT + 11].copy_from_slice(&v);
    }
    // Session 32: the interface panel (not in the theatre: there the interface goes on the screen) and the blink.
    if theatre.is_none()
        && let Some([c, u, v]) = pose.and_then(|p| super::play::hud_panel(p, hf / wf.max(1.0)))
    {
        extra[HUD_AT..HUD_AT + 3].copy_from_slice(&c);
        extra[HUD_AT + 3] = 1.0;
        extra[HUD_AT + 4..HUD_AT + 7].copy_from_slice(&u);
        extra[HUD_AT + 8..HUD_AT + 11].copy_from_slice(&v);
    }
    extra[HUD_AT + 12] = super::blink::fade();
    extra[HUD_AT + 13] = super::play::wheel_dim();
    let Some((extra_va, extra_at)) = p.extra_slot(device) else { return false };
    // SAFETY: our mapped slot of EXTRA_SLOT bytes, not read by a list in flight (a ring).
    unsafe { std::ptr::copy_nonoverlapping(extra.as_ptr(), extra_at.cast::<f32>(), extra.len()) };
    // Session 28: the laser's hit distance, read back HIT_LAG pictures later (`play::set_laser_hit`).
    let hit = p.hit_buffers(device);
    let hit_slot = p.next_hit;
    p.next_hit = (p.next_hit + 1) % HIT_RING;
    if hit.is_none() {
        // No hit buffer bound: the shader must not write one (the laser stays off).
        // SAFETY: our mapped slot, written above.
        unsafe { *extra_at.cast::<f32>().add(3) = 0.0 };
    }
    if let Some((_, _, _, rb)) = &hit {
        let old = (hit_slot + HIT_RING - HIT_LAG) % HIT_RING;
        // SAFETY: our persistently mapped readback ring; that slot's copy ran pictures ago (a stale value is harmless).
        let v = f32::from_bits(unsafe { std::ptr::read_volatile((rb + old * 256) as *const u32) });
        super::play::set_laser_hit((v.is_finite() && v > 0.05 && v < 1e5).then_some(v));
    }
    let over_tex = over.map(|o| o.0.clone());
    // SAFETY: an open list; live textures in the states named; the heap's slots are not read by a
    // list in flight (a ring of 24).
    unsafe {
        srv(device, &scene_res, colour_view(scene_fmt), at(0));
        match over {
            Some((o, f)) => srv(device, o, colour_view(f), at(1)),
            None => srv(device, &scene_res, colour_view(scene_fmt), at(1)),
        }
        srv(device, &lin, DXGI_FORMAT_R32_FLOAT, at(2));
        // The panel's picture (or any texture when not shown: the shader does not read it then).
        match &panel_tex {
            Some(t) => device.CreateShaderResourceView(
                t,
                Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: u32::MAX, ..Default::default() } },
                }),
                at(3),
            ),
            None => srv(device, &lin, DXGI_FORMAT_R32_FLOAT, at(3)),
        }
        list.ResourceBarrier(&[
            barrier(&left, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET),
            barrier(&right, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET),
        ]);
        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetGraphicsRootSignature(&p.warp_root);
        list.SetPipelineState(&pso);
        list.SetGraphicsRootDescriptorTable(0, gpu);
        list.SetGraphicsRootConstantBufferView(2, extra_va);
        if let Some((uav, init, _, _)) = &hit {
            list.ResourceBarrier(&[barrier(uav, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyBufferRegion(uav, 0, init, 0, 4);
            list.ResourceBarrier(&[barrier(uav, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            list.SetGraphicsRootUnorderedAccessView(3, uav.GetGPUVirtualAddress());
        }
        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.RSSetViewports(&[D3D12_VIEWPORT { Width: wf, Height: hf, MaxDepth: 1.0, ..Default::default() }]);
        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }]);
        for (eye, target) in [&left, &right].into_iter().enumerate() {
            let dir: f32 = if eye == 0 { -1.0 } else { 1.0 };
            let mut c = [0u32; 48];
            let head: [u32; 12] = [
                k.to_bits(),
                dir.to_bits(),
                zmin.to_bits(),
                hud.to_bits(),
                dscale[0].to_bits(),
                dscale[1].to_bits(),
                steps,
                debug,
                u32::from(over.is_some()),
                vignette.to_bits(),
                hole.to_bits(),
                super::play::hud_scale().to_bits(),
            ];
            c[..12].copy_from_slice(&head);
            c[12] = tanx.to_bits();
            c[13] = tany.to_bits();
            c[14] = (dir * ipd * 0.5).to_bits();
            c[15] = (if shapes.is_some() { 1.0f32 } else { 0.0 }).to_bits();
            let rtv = host.rtv(0, Some(target), None);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.SetGraphicsRoot32BitConstants(1, 48, c.as_ptr().cast(), 0);
            list.DrawInstanced(3, 1, 0, 0);
        }
        list.ResourceBarrier(&[
            barrier(&left, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE),
            barrier(&right, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE),
        ]);
        if let Some((uav, _, back, _)) = &hit {
            list.ResourceBarrier(&[barrier(uav, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyBufferRegion(back, (hit_slot * 256) as u64, uav, 0, 4);
            list.ResourceBarrier(&[barrier(uav, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        }
        let spec_pso = if mirror.is_some() && mirror_mode() == 2 {
            let bd = mirror.map(|m| m.0.GetDesc()).unwrap_or_default();
            p.spec_pso(device, colour_view(bd.Format)).ok()
        } else {
            None
        };
        if let (Some((back, state)), Some(pso), Some(head)) = (mirror, &spec_pso, pose) {
            // Session 32: the spectator view (see SPECTATOR).
            let bd = back.GetDesc();
            let qs = spectator_q(head.orientation);
            let hq = head.orientation;
            let inv = [-hq[0], -hq[1], -hq[2], hq[3]];
            let rel = {
                let (a, b) = (inv, qs);
                [
                    a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
                    a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
                    a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
                    a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
                ]
            };
            let tsx = (env_f32("VICTORY_VR_SPECTATOR_FOV", 90.0).clamp(30.0, 150.0).to_radians() * 0.5).tan();
            let tsy = tsx * bd.Height as f32 / (bd.Width as f32).max(1.0);
            let consts = [rel[0], rel[1], rel[2], rel[3], tsx, tsy, tanx, tany].map(f32::to_bits);
            srv(device, &left, colour_view(desc.Format), at(6));
            list.ResourceBarrier(&[barrier(&left, D3D12_RESOURCE_STATE_COPY_SOURCE, READ)]);
            if state != D3D12_RESOURCE_STATE_RENDER_TARGET {
                list.ResourceBarrier(&[barrier(back, state, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            }
            let rtv = host.rtv(0, Some(back), None);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.SetGraphicsRootSignature(&p.spec_root);
            list.SetPipelineState(pso);
            list.SetGraphicsRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (6 * step) as u64 });
            list.SetGraphicsRoot32BitConstants(1, 8, consts.as_ptr().cast(), 0);
            list.RSSetViewports(&[D3D12_VIEWPORT { Width: bd.Width as f32, Height: bd.Height as f32, MaxDepth: 1.0, ..Default::default() }]);
            list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: bd.Width as i32, bottom: bd.Height as i32 }]);
            list.DrawInstanced(3, 1, 0, 0);
            if state != D3D12_RESOURCE_STATE_RENDER_TARGET {
                list.ResourceBarrier(&[barrier(back, D3D12_RESOURCE_STATE_RENDER_TARGET, state)]);
            }
            list.ResourceBarrier(&[barrier(&left, READ, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        } else if let Some((back, state)) = mirror {
            let bd = back.GetDesc();
            if (bd.Width, bd.Height, colour_view(bd.Format)) == (desc.Width, desc.Height, colour_view(desc.Format)) {
                // `VICTORY_VR_MIRROR_EYE=right`: the window shows the right eye (recording: aiming
                // down sights lines up with the right eye); `=alt`: switches eye every 120 frames (checks).
                let eye = std::env::var("VICTORY_VR_MIRROR_EYE").unwrap_or_default();
                let use_right = eye == "right" || (eye == "alt" && (frame.number / 120) % 2 == 1);
                let shown = if use_right { &right } else { &left };
                if state != D3D12_RESOURCE_STATE_COPY_DEST {
                    list.ResourceBarrier(&[barrier(back, state, D3D12_RESOURCE_STATE_COPY_DEST)]);
                }
                list.CopyResource(back, shown);
                if state != D3D12_RESOURCE_STATE_COPY_DEST {
                    list.ResourceBarrier(&[barrier(back, D3D12_RESOURCE_STATE_COPY_DEST, state)]);
                }
            }
        }
    }
    super::cam::set_shown(pose, ipd);
    host.on_graphics_queue(|queue| super::xr::record(device, queue, list, [&left, &right], &desc));
    // SAFETY: as above.
    unsafe {
        list.ResourceBarrier(&[
            barrier(&left, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
            barrier(&right, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST),
        ]);
    }
    // Keep what the list names alive until it ran: the heap and textures live in PASSES (never
    // freed while VR runs, except a resized eye/copy texture: rare, a frame or two of risk).
    let _ = (over_tex, lin);
    let n = RECORDED.fetch_add(1, Relaxed);
    if n == 0 || n.is_power_of_two() && n >= 1024 {
        tracing::info!(pictures = n + 1, ipd, k, p00, vfov_deg = frame.depth.vfov.to_degrees(), steps, zmin, hud, ?render, "VR: both eyes drawn from one picture");
    }
    true
}
