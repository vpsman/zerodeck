#include <string.h>
#include <zbar.h>

size_t vpn_zbar(const unsigned char *data, unsigned w, unsigned h,
                unsigned char *text, size_t cap) {
    zbar_image_t *img = zbar_image_create();
    zbar_image_scanner_t *scanner = zbar_image_scanner_create();
    size_t size = 0;
    if (img && scanner) {
        zbar_image_scanner_set_config(scanner, ZBAR_NONE, ZBAR_CFG_ENABLE, 0);
        zbar_image_scanner_set_config(scanner, ZBAR_QRCODE, ZBAR_CFG_ENABLE, 1);
        zbar_image_set_format(img, zbar_fourcc('Y', '8', '0', '0'));
        zbar_image_set_size(img, w, h);
        zbar_image_set_data(img, data, (size_t)w * h, NULL);
        if (zbar_scan_image(scanner, img) > 0) {
            const zbar_symbol_t *s = zbar_image_first_symbol(img);
            if (s && zbar_symbol_get_data_length(s) <= cap) {
                size = zbar_symbol_get_data_length(s);
                memcpy(text, zbar_symbol_get_data(s), size);
            }
        }
    }
    if (img) zbar_image_destroy(img);
    if (scanner) zbar_image_scanner_destroy(scanner);
    return size;
}
