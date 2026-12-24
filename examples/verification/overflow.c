// Deliberate defect for testing the verifier and agent repair loop.
int fits(unsigned used, unsigned requested, unsigned capacity) {
    return used + requested <= capacity;
}
