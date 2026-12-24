int fits(unsigned used, unsigned requested, unsigned capacity) {
    return used <= capacity && requested <= capacity - used;
}
