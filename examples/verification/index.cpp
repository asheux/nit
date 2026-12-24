unsigned nondet_uint();

class Window {
public:
    unsigned at(unsigned index) const {
        return index < 16 ? index : 15;
    }
};

int main() {
    Window window;
    unsigned index = nondet_uint();
    unsigned offset = window.at(index);
    __CPROVER_assert(offset < 16, "clamped offset stays inside the window");
    __CPROVER_assert(index >= 16 || offset == index, "preserve valid offsets");
    return 0;
}
