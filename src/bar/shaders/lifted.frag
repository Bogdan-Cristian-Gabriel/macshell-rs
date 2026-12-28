// A window in the hand: shadow, dark backing, its picture (a) with round corners. u[2]: the window in pixels; u[3]: radius, blur of the
// shadow, how far down it lies, its darkness; u[4]: line around it, there is a picture, pixels per logical pixel, the picture is opaque
float far(vec2 q, vec2 h, float r) { vec2 d = abs(q) - (h - r); return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r; }
void main() {
    vec2 h = u[2].zw * 0.5, q = p - u[2].xy - h;
    float r = u[3].x, bl = u[3].y, d = far(q, h, r), cov = clamp(0.5 - d, 0.0, 1.0), k = u[4].z;
    vec4 c = vec4(0.0);
    if (cov > 0.0) {
        c = vec4(vec3(0.09, 0.08, 0.09) * 0.88, 0.88);
        if (u[4].y > 0.0) {
            vec4 s = texture(a, (p - u[2].xy) / u[2].zw);
            if (u[4].w > 0.0) s.a = 1.0;
            c = s + c * (1.0 - s.a);
        }
        if (u[4].x > 0.0) {
            float e = clamp(1.0 - abs(d + 0.5 * k) / (0.5 * k + 0.5), 0.0, 1.0) * 0.25;
            c = c * (1.0 - e) + e;
        }
        c *= cov;
    }
    float s = clamp((bl - far(q - vec2(0.0, u[3].z), h, r)) / (2.0 * bl), 0.0, 1.0);
    c.a += s * s * (3.0 - 2.0 * s) * u[3].w * (1.0 - cov);
    o = c * u[1].z;
}
