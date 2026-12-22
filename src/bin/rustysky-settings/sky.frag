// The sky behind the introduction. The version line is added at run time.
#ifdef GL_ES
precision highp float;
#endif
uniform vec2 u_size;   // pixels
uniform vec2 u_mark;   // the mark, in window heights from the center, y up
uniform float u_time;
uniform float u_birth; // seconds since the mark appeared, negative before
uniform float u_dawn;  // 0 is night and 1 is morning
uniform float u_glow;
out vec4 color;

float hash(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

float noise(vec2 p) {
    vec2 i = floor(p), f = fract(p);
    f = f * f * (3. - 2. * f);
    return mix(mix(hash(i), hash(i + vec2(1., 0.)), f.x),
               mix(hash(i + vec2(0., 1.)), hash(i + vec2(1., 1.)), f.x), f.y);
}

float clouds(vec2 p) {
    float sum = 0., size = .5;
    for (int i = 0; i < 4; i++) {
        sum += size * noise(p);
        p = mat2(1.6, 1.2, -1.2, 1.6) * p;
        size *= .5;
    }
    return sum;
}

float stars(vec2 p, float cells) {
    p *= cells;
    vec2 cell = floor(p);
    float seed = hash(cell);
    vec2 at = .25 + .5 * vec2(hash(cell + 7.), hash(cell + 13.));
    float twinkle = .55 + .45 * sin(u_time * (.6 + 2. * seed) + seed * 40.);
    return step(.86, seed) * twinkle * smoothstep(.09, .0, length(fract(p) - at));
}

void main() {
    vec2 uv = gl_FragCoord.xy / u_size;
    vec2 p = (gl_FragCoord.xy - .5 * u_size) / u_size.y;

    vec3 night = mix(vec3(.030, .045, .105), vec3(.008, .010, .028), uv.y);
    vec3 morning = mix(vec3(.17, .32, .66), vec3(.03, .07, .20), uv.y);
    vec3 c = mix(night, morning, u_dawn);

    c += vec3(.75, .85, 1.) * (stars(p, 16.) + .6 * stars(p + 3.1, 30.)) * (1. - .7 * u_dawn);

    float warp = clouds(p * 1.7 + vec2(0., u_time * .05));
    float veil = clouds(p * vec2(1.3, 2.4) + vec2(u_time * .035, 0.) + 1.5 * warp);
    float awake = .35 + .65 * smoothstep(-2.3, 1.5, u_birth);
    vec3 tint = mix(vec3(.08, .22, .72), vec3(.42, .72, 1.), smoothstep(.45, .8, veil));
    c += tint * smoothstep(.42, .95, veil) * awake * (.55 + .35 * u_dawn);

    float d = length(p - u_mark);
    c += vec3(.30, .55, 1.) * exp(-d * 5.) * u_glow;
    if (u_birth > 0.) {
        float ring = (d - u_birth * .85) * 16.;
        c += vec3(.55, .78, 1.) * exp(-ring * ring) * exp(-u_birth * 1.9) * .9;
        c += vec3(.7, .85, 1.) * exp(-u_birth * 4.) * exp(-d * 2.2) * .55;
    }

    c *= 1. - .35 * dot(p, p);
    // Noise below one color step hides banding in the dark gradients.
    c += (hash(gl_FragCoord.xy + fract(u_time)) - .5) / 255.;
    color = vec4(c, 1.);
}
