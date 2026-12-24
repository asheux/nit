// An arbitrary request must fit entirely inside a fixed-size buffer.
unsigned nondet_uint(void);
int fits(unsigned used, unsigned requested, unsigned capacity);

int main(void) {
    unsigned capacity = nondet_uint();
    unsigned used = nondet_uint();
    unsigned requested = nondet_uint();
    int accepted = fits(used, requested, capacity);
    // The reference uses wider arithmetic so wraparound cannot mask a bug.
    __CPROVER_assert(accepted == ((unsigned long long)used + requested <= capacity),
                     "accept exactly the requests that fit");
    return 0;
}
