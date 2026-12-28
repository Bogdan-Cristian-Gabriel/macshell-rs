// dust.frag of MacShell: a card (a) breaks into specks that fly up and to the right, in a wave from left to right.
// u[2]: the card's corner in pixels, pixels per logical pixel, seed; u[3]: its size, progress, how far they fly; u[4].xy: size of a
float life(float x, float h) { return clamp((u[3].z * 1.45 - x / u[3].x * 0.55 - h * 0.25) / 0.55, 0.0, 1.0); }
void main() {
    vec2 q = (p - u[2].xy) / u[2].z, s = q;
    float t = 0.0, h = 0.0;
    for (int i = 0; i < 3; i++) {
        h = fract(sin(dot(floor(s / 2.5) + u[2].w * 13.1, vec2(127.1, 311.7))) * 43758.5453);
        t = life(s.x, h);
        s = q - normalize(vec2(1.0, -0.35 - h * 0.9)) * u[3].w * (0.45 + 0.55 * h) * t * t;
    }
    if (s.x < 0.0 || s.y < 0.0 || s.x >= u[3].x || s.y >= u[3].y) discard;
    float keep = t <= 0.0 ? 1.0 : step(h * 0.85, 1.0 - t) * (1.0 - t);
    o = texture(a, (floor(s * u[2].z) + 0.5) / u[4].xy) * keep * u[1].z;
}
