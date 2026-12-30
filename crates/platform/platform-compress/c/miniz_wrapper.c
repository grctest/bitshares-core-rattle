#include <stdlib.h>
#include "miniz.c"

/* One-shot miniz zlib compression with the exact fc::zlib_compress flags:
 * TDEFL_WRITE_ZLIB_HEADER | TDEFL_DEFAULT_MAX_PROBES. */
unsigned char* rattle_miniz_zlib_compress(const unsigned char* data, size_t len, size_t* out_len) {
    return (unsigned char*)tdefl_compress_mem_to_heap(
        data, len, out_len, TDEFL_WRITE_ZLIB_HEADER | TDEFL_DEFAULT_MAX_PROBES);
}

void rattle_miniz_free(void* pointer) {
    free(pointer);
}
