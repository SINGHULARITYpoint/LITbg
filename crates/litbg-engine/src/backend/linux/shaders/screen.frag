#version 450
// Turns a decoded picture into screen colours and shows the part of it that fits the screen.
layout(set = 0, binding = 0) uniform sampler2D plane0; // brightness, or the whole picture
layout(set = 0, binding = 1) uniform sampler2D plane1; // colour, at half size
layout(push_constant) uniform Look {
    vec4 part;       // left, top, width and height of what shows, 0 to 1
    vec4 red;        // each colour from (Y, Cb, Cr, 1)
    vec4 green;
    vec4 blue;
    int whole;       // plane0 already holds red, green and blue
} look;
layout(location = 0) in vec2 at;
layout(location = 0) out vec4 colour;
void main() {
    vec2 p = look.part.xy + at * look.part.zw;
    if (look.whole != 0) {
        colour = vec4(texture(plane0, p).rgb, 1.0);
        return;
    }
    vec4 ycc = vec4(texture(plane0, p).r, texture(plane1, p).rg, 1.0);
    colour = vec4(dot(look.red, ycc), dot(look.green, ycc), dot(look.blue, ycc), 1.0);
}
