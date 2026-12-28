// The blurred desktop (a) in the shape of a picture (b). u[2]: place of the desktop in the pixels of what is drawn into; u[3].x: lift
void main() {
    float m = texture(b, (p - u[0].xy) / u[0].zw).a;
    if (m <= 0.0) discard;
    vec3 c = texture(a, clamp((p - u[2].xy) / u[2].zw, 0.001, 0.999)).rgb + u[3].x;
    float g = dot(c, vec3(0.299, 0.587, 0.114));
    o = vec4(clamp(g + (c - g) * 1.3, 0.0, 1.0) * m, m) * u[1].z;
}
