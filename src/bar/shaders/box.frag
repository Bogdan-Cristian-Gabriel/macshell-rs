// A rectangle with round corners. u[2]: rectangle in pixels; u[3]: radius, width of the line (0 = filled), reach of the fade to
// the sides; u[4]: colour, not multiplied by its opacity
float far(vec2 q, vec2 h, float r) { vec2 d = abs(q) - (h - r); return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r; }
void main() {
    vec2 h = u[2].zw * 0.5, q = p - u[2].xy - h;
    float d = far(q, h, min(u[3].x, min(h.x, h.y))), l = u[3].y;
    float c = l > 0.0 ? clamp(0.5 * l + 0.5 - abs(d), 0.0, min(l, 1.0)) : clamp(0.5 - d, 0.0, 1.0);
    if (u[3].z > 0.0) {
        float t = clamp((h.x - abs(q.x)) / u[3].z, 0.0, 1.0);
        c *= 1.0 - t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    }
    float al = u[4].a * c * u[1].z;
    if (al <= 0.0) discard;
    o = vec4(u[4].rgb * al, al);
}
