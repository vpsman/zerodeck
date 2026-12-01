// Follow two growing mono S16_LE files at 48 kHz, in 10 ms windows.
#include <complex.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

enum { window = 480 };
struct channel {
    FILE *file;
    int index, start, acquire, flagged, weak, events, history;
    double complex last[2], deltas[8][2];
};

static double complex basis[2][window];

static void score(struct channel *c, int reference, const int16_t *samples)
{
    double complex tone[2] = {0};
    for (int f = 0; f < 2; f++)
        for (int i = 0; i < window; i++)
            tone[f] += samples[i] * basis[f][i];

    double amplitude = fmin(cabs(tone[0]), cabs(tone[1])) * (reference ? 8 : 1);
    if (c->start < 0) {
        c->acquire = c->index > 45 && amplitude >= 55 ? c->acquire + 1 : 0;
        if (c->acquire < 4) return;
        c->start = c->index;
    }
    if (amplitude < 30) {
        c->weak++;
        return;
    }
    int event = cabs(c->last[0]) > 0;
    for (int f = 0; f < 2; f++) {
        double complex delta = tone[f] * conj(c->last[f]);
        if (reference && c->history >= 7) {
            double complex before = c->deltas[(c->history - 6) % 8][f];
            double complex center = c->deltas[(c->history - 3) % 8][f];
            event &= fabs(carg(delta * conj(before))) < .30 &&
                     fabs(carg(center * conj(before))) > .32;
        } else {
            event &= !reference && fabs(carg(delta)) > .32;
        }
        c->deltas[c->history % 8][f] = delta;
        c->last[f] = tone[f];
    }
    c->history++;
    if (event && !c->flagged) {
        c->events++;
        printf("channel=%d event_ms=%d\n", reference,
               10 * (c->index - c->start - (reference ? 3 : 0)));
    }
    c->flagged = event;
}

int main(int argc, char **argv)
{
    int limit = argc == 4 ? atoi(argv[3]) : 0;
    if (limit < 1 || limit > 2000) {
        fputs("usage: pair USB.raw REFERENCE.raw WINDOWS (1..2000)\n", stderr);
        return 2;
    }
    struct channel channels[2] = {0};
    for (int j = 0; j < 2; j++) {
        channels[j].file = fopen(argv[j + 1], "rb");
        if (!channels[j].file) { perror(argv[j + 1]); return 2; }
        channels[j].start = -1;
        double hz = j ? 5700 : 4300;
        for (int k = 0; k < window; k++)
            basis[j][k] = cexp(-2 * I * M_PI * hz * k / 48000) / window;
    }
    for (int t = 0; t < 20000; t++) {
        int done = 0;
        for (int j = 0; j < 2; j++) {
            struct channel *c = &channels[j];
            if (c->start >= 0 && c->index - c->start >= limit) { done++; continue; }
            int16_t samples[window];
            long pos = ftell(c->file);
            clearerr(c->file);
            if (fread(samples, sizeof(*samples), window, c->file) != window) {
                if (ferror(c->file) || fseek(c->file, pos, SEEK_SET)) return 2;
                continue;
            }
            score(c, j, samples);
            c->index++;
        }
        if (done == 2 || channels[0].events > 2 || channels[1].events > 2) break;
        usleep(2000);
    }
    int rejected = 0;
    for (int j = 0; j < 2; j++) {
        struct channel *c = &channels[j];
        int windows = c->start < 0 ? 0 : c->index - c->start;
        printf("channel=%d acquired=%d windows=%d weak=%d glitches=%d\n",
               j, c->start, windows, c->weak, c->events);
        rejected |= windows != limit || c->weak || c->events;
        fclose(c->file);
    }
    return rejected;
}
