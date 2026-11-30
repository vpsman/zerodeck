/* moonlight-common-c logs through a variadic callback, which Rust cannot
 * define on stable; format here and hand Rust a finished line. */
#include <stdarg.h>
#include <stdio.h>

void zerodeck_moonlight_log(const char *line);

void zerodeck_moonlight_log_shim(const char *format, ...)
{
	char line[512];
	va_list ap;
	va_start(ap, format);
	vsnprintf(line, sizeof line, format, ap);
	va_end(ap);
	zerodeck_moonlight_log(line);
}
