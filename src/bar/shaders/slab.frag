// Liquid Glass: `Slab::shade` in glass.rs, line by line. a: the blurred desktop
// u[2]: place of the glass (without its padding) in pixels, pixels per unit; u[3]: size and place in the desktop's units, u[4]: the
// desktop picture's rectangle in the same units; u[5]: radius, thickness, strength, tint; u[6]: rim, grain, shadow, flat; u[7]: ring, dark, split, dock
float far(vec2 q, vec2 h, float r) { vec2 d = abs(q) - (h - r); return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r; }
float hash(vec2 v) { vec3 q = fract(vec3(v.xyx) * 0.1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }
vec3 at(vec2 s) { return texture(a, clamp((s - u[4].xy) / u[4].zw, 0.001, 0.999)).rgb; }
void main() {
    float k = u[2].z;
    vec2 size = u[3].xy, h = size * 0.5, q = (p - u[2].xy) / k - h;
    float radius = min(u[5].x, min(h.x, h.y)), thick = u[5].y, strength = u[5].z, tint = u[5].w, rim = u[6].x, grain = u[6].y;
    float sd = far(q, h, radius), cov = clamp(0.5 - sd, 0.0, 1.0);
    float shadow = u[6].z > 0.0 ? 0.30 * u[6].z * (1.0 - smoothstep(-2.0, 9.0, far(q - vec2(0.0, 3.0), h, radius))) : 0.0;
    if (sd > 1.0) { o = vec4(0.0, 0.0, 0.0, shadow) * u[1].z; return; }
    float dark = u[7].y, t = max(-sd, 0.0);
    vec2 d = abs(q) - (h - radius), sg = vec2(q.x >= 0.0 ? 1.0 : -1.0, q.y >= 0.0 ? 1.0 : -1.0), m = max(d, 0.0);
    float ml = length(m);
    vec2 g = ml > 1e-4 ? m / ml * sg : d.x > d.y ? vec2(sg.x, 0.0) : vec2(0.0, sg.y);
    float bz = max(min(size.y * 0.36, 26.0), 1.0) * 1.45;
    float om = 1.0 - clamp(t / bz, 0.0, 1.0);
    float slope = om > 0.0 ? min(om * om * om / pow(max(1.0 - om * om * om * om, 1e-3), 0.75), 7.0) : 0.0;
    vec2 off = vec2(0.0);
    if (slope > 1e-5) {
        float nz = 1.0 / sqrt(slope * slope + 1.0), eta = 1.0 / 1.5;
        vec2 n = g * slope * nz;
        float al = -eta * nz + sqrt(max(1.0 - eta * eta * (1.0 - nz * nz), 0.0));
        float rz = min(-eta - al * nz, -0.2);
        off = -al * n * (thick * strength * 1.6 * 1.35 / -rz);
    }
    vec2 from = u[3].zw + h + vec2(q.x, q.y * (1.0 - 0.05 * strength * 1.6 * 1.5));
    float dsp = 0.06 * strength * u[7].z * 0.6;
    vec3 col = slope > 1e-5 ? vec3(at(from + off * (1.0 + dsp)).r, at(from + off).g, at(from + off * (1.0 - dsp)).b) : at(from);
    float l = dot(col, vec3(0.2126, 0.7152, 0.0722)), ty = clamp((q.y + h.y) / size.y, 0.0, 1.0);
    vec3 tc = dark > 0.5 ? vec3(0.09, 0.09, 0.10) : vec3(1.0);
    vec2 px = floor(p - u[2].xy + 10.0 * k) + 0.5;
    float gn = (hash(px) + hash(px * 1.7 + 17.0) - 1.0) * grain * 0.2;
    if (u[7].w > 0.5) {
        if (cov <= 0.0) discard;
        float lw = smoothstep(0.30, 0.80, l), adapt = mix(0.78, 1.28, dark > 0.5 ? lw : 1.0 - lw);
        float lift = mix(0.055, 0.020, dark) + (1.0 - ty) * mix(0.040, 0.034, dark);
        float ay = pow(abs(g.y), 1.5), wt = smoothstep(-0.3, 0.3, -g.y), kk = (t - 0.7) / 0.55;
        float fe = ((0.025 + ay * mix(0.275, 0.155, wt)) * exp(-kk * kk) + ay * mix(0.10, 0.055, wt) * exp(-t / mix(3.0, 4.5, wt))) * clamp(rim * 11.111111, 0.0, 3.0);
        vec3 c = (mix(mix(vec3(l), col, 1.25), tc, clamp(tint * 0.55 * adapt, 0.0, 1.0)) + lift) * (1.0 + fe) + fe * 0.10 + gn;
        o = vec4(clamp(c, 0.0, 1.0) * cov, cov) * u[1].z;
        return;
    }
    float lift = mix(0.055, 0.020, dark) + (1.0 - ty) * mix(0.040, 0.030, dark), ik = 1.0 - u[6].w;
    float shade = (1.0 - 0.12 * exp(-t / 6.0) * clamp(g.y, 0.0, 1.0) * ik) * (1.0 - 0.10 * exp(-t / (bz * 0.45)) * ik);
    col = (mix(mix(vec3(l), col, 1.25), tc, tint * 0.55) + lift) * shade;
    vec3 rc = clamp(col * 1.5 + 0.12, 0.0, 1.0);
    float facing = dot(g, vec2(-0.55, -0.83)) / length(vec2(0.55, 0.83));
    float spec = pow(max(facing, 0.0), 1.6) + 0.55 * pow(max(-facing, 0.0), 2.2);
    float edge = (exp(-t / 1.1) * (0.18 + 0.78 * spec) + exp(-t / 5.0) * 0.10 * (0.30 + spec)) * rim * mix(0.85, 1.0, dark);
    float mm = (t - bz * 0.5) / (bz * 0.2 + 1.0), men = exp(-mm * mm) * 0.07 * (0.35 + spec) * rim;
    float ring = u[7].x > 0.0 ? (1.0 - smoothstep(u[7].x * 0.5, u[7].x * 0.5 + 1.0, t)) * (0.55 + 0.35 * clamp(facing * 0.5 + 0.5, 0.0, 1.0)) : 0.0;
    vec3 c = mix(col + (edge + men) * rc, rc, ring) + gn;
    o = vec4(clamp(c, 0.0, 1.0) * cov, cov + shadow * (1.0 - cov)) * u[1].z;
}
