// The "Red Ink" look, shared by every screen: one red ink on white paper, thin rules,
// square corners, and blobs of halftone dots drifting behind the content.
#pragma once
#include <3ds.h>
#include <citro2d.h>
#include <string>
#include <vector>

namespace ui {

constexpr float TOP_W = 400, BOT_W = 320, SCREEN_H = 240;

struct Palette {
    u32 ink;    // text, rules, my own bubbles
    u32 paper;  // what everything is printed on
    u32 faint;  // ink at low strength, for secondary text
};

void init();
void exit();
void setDark(bool dark);
const Palette& pal();

// Call once per frame before drawing any text.
void beginFrame();

// Drifting halftone blobs. `eye` is -slider for the left eye, +slider for the right eye
// and 0 for a flat picture: dots sink behind the screen, and the thick middle of each
// blob sinks deeper than its edge, so the blobs read as rounded shapes in 3D.
void lava(float width, float height, double time, float eye = 0);

enum class Align { Left, Center, Right };

// Draws one line of text; returns its width in pixels.
float text(float x, float y, float size, u32 color, const std::string& s,
           Align align = Align::Left, float wrapWidth = 0);
// Same, drawn twice a hair apart so it reads as bold.
float textBold(float x, float y, float size, u32 color, const std::string& s,
               Align align = Align::Left);
float textWidth(float size, const std::string& s);
// Splits text into lines no wider than maxWidth (breaks at spaces, keeps newlines).
std::vector<std::string> wrap(float size, const std::string& s, float maxWidth, size_t maxLines = 0);
// Cuts one line to fit maxWidth, ending in "..." if it had to.
std::string fit(float size, const std::string& s, float maxWidth);
float textHeight(float size, const std::string& s, float wrapWidth = 0);

void rule(float x, float y, float w);                       // thin ink line
void box(float x, float y, float w, float h, u32 color);    // filled rectangle
void border(float x, float y, float w, float h);            // square ink outline
// Paper patch behind text that sits on the dots.
void onPaper(float x, float y, float w, float h);
// Square button. Returns true when the stylus was released inside it this frame.
bool button(float x, float y, float w, float h, const std::string& label,
            bool filled = true, bool enabled = true);

// Stylus state for the bottom screen, updated by beginFrame().
struct Touch { bool down, pressed, released; float x, y; };
const Touch& touch();

}  // namespace ui
