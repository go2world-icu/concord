#ifndef CONCORD_IOS_H
#define CONCORD_IOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

int32_t concord_ios_start(void);
int32_t concord_ios_shutdown(void);
int32_t concord_ios_set_interface(const char *name);
int32_t concord_ios_set_dns_servers(const char *servers);
bool concord_ios_ready(void);

typedef bool (*concord_ios_deliver_fn)(void *context, const uint8_t *data, size_t len);
typedef void (*concord_ios_release_fn)(void *context);

uint64_t concord_ios_open(concord_ios_deliver_fn deliver, void *context,
                          concord_ios_release_fn release);
int32_t concord_ios_send(uint64_t session, const uint8_t *data, size_t len);
void concord_ios_close(uint64_t session);
uint64_t concord_ios_adopt_fd(int32_t fd);

#ifdef __cplusplus
}
#endif

#endif
