/* padpilot-pair: pairs Padpilot with this (jailbroken) console with nothing typed.
 *
 * Sent to the console's ELF loader (port 9021). Listens on TCP 9224 and answers one-line
 * commands, each with one JSON line:
 *   PAIR <fw hex>  turn Remote Play on (service, and per-user on FW >= 10.00), generate a PIN,
 *                  read the signed-in user's PSN account id from the registry:
 *                  {"ok":true,"pin":"12345678","account_id":"<base64>","user":"<name>"}
 *   STATUS         {"ok":true,"status":N,"err":"0x…"} (sceRemoteplayConfirmDeviceRegist)
 *   CANCEL         make the live PIN unusable
 *   QUIT           exit
 * Exits by itself after 5 minutes.
 *
 * The same logic as PS5Upload's helper (payload/src/remoteplay.c, GPL-3.0-or-later; its account-id
 * lookup comes from elf-arsenal, GPL-3.0-or-later): registry keys from ps5-payload-dev's regmgr.h.
 * SPDX-License-Identifier: GPL-3.0-or-later */
#include <arpa/inet.h>
#include <dlfcn.h>
#include <netinet/in.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define PORT 9224
#define LIFETIME_S 300

int sceUserServiceInitialize(void *params);
int sceUserServiceGetForegroundUser(int *user_id);
int sceUserServiceGetLoginUserIdList(int *id_list);
int sceUserServiceGetUserName(int user_id, char *name, size_t size);

typedef int (*reg_get_int_fn)(uint32_t key, int *out);
typedef int (*reg_set_int_fn)(uint32_t key, int val);
typedef int (*reg_get_bin_fn)(uint32_t key, void *buf, size_t size);
typedef int (*rp_init_fn)(void *opt, size_t opt_size);
typedef int (*rp_gen_pin_fn)(uint32_t *pin);
typedef int (*rp_confirm_fn)(uint32_t *status, uint32_t *errcode);
typedef int (*rp_pin_err_fn)(int errcode);

static reg_get_int_fn reg_get_int;
static reg_set_int_fn reg_set_int;
static reg_get_bin_fn reg_get_bin;
static rp_init_fn rp_init;
static rp_gen_pin_fn rp_gen_pin;
static rp_confirm_fn rp_confirm;
static rp_pin_err_fn rp_pin_err;

#define KEY_SERVICE_ENABLE 1098973184u

static uint32_t ent(uint32_t slot, uint32_t base, uint32_t fallback) {
  if (slot < 1 || slot > 16) return fallback;
  return (slot - 1) * 65536u + base;
}
static uint32_t key_user_id(uint32_t s) { return ent(s, 125829376u, 127140096u); }
static uint32_t key_account_id(uint32_t s) { return ent(s, 125830400u, 127141120u); }
static uint32_t key_user_enable(uint32_t s) { return ent(s, 125859841u, 127170561u); }

static void resolve(void) {
  reg_get_int = (reg_get_int_fn)dlsym(RTLD_DEFAULT, "sceRegMgrGetInt");
  reg_set_int = (reg_set_int_fn)dlsym(RTLD_DEFAULT, "sceRegMgrSetInt");
  reg_get_bin = (reg_get_bin_fn)dlsym(RTLD_DEFAULT, "sceRegMgrGetBin");
  static const char *paths[] = {
      "/system/common/lib/libSceRemoteplay.sprx",
      "/system_ex/common/lib/libSceRemoteplay.sprx",
      "/system/priv/lib/libSceRemoteplay.sprx",
  };
  void *lib = NULL;
  for (size_t i = 0; i < sizeof(paths) / sizeof(paths[0]) && !lib; i++) lib = dlopen(paths[i], RTLD_NOW | RTLD_GLOBAL);
  if (!lib) lib = RTLD_DEFAULT;
  rp_init = (rp_init_fn)dlsym(lib, "sceRemoteplayInitialize");
  rp_gen_pin = (rp_gen_pin_fn)dlsym(lib, "sceRemoteplayGeneratePinCode");
  rp_confirm = (rp_confirm_fn)dlsym(lib, "sceRemoteplayConfirmDeviceRegist");
  rp_pin_err = (rp_pin_err_fn)dlsym(lib, "sceRemoteplayNotifyPinCodeError");
}

/* Registry slot 1..16 of user `uid`, or -1. */
static int slot_for(int uid) {
  if (uid <= 0 || !reg_get_int) return -1;
  for (uint32_t i = 1; i <= 16; i++) {
    int v = 0;
    if (reg_get_int(key_user_id(i), &v) == 0 && v == uid) return (int)i;
  }
  return -1;
}

static int has_account(int slot, uint8_t raw[8]) {
  if (slot < 1 || !reg_get_bin) return 0;
  memset(raw, 0, 8);
  if (reg_get_bin(key_account_id((uint32_t)slot), raw, 8) != 0) return 0;
  for (int i = 0; i < 8; i++)
    if (raw[i]) return 1;
  return 0;
}

/* The signed-in user with an activated PSN account: the foreground one, else the first logged in. */
static int pick_user(int *uid_out, int *slot_out, uint8_t raw[8]) {
  int uid = -1;
  if (sceUserServiceGetForegroundUser(&uid) == 0 && uid > 0) {
    int s = slot_for(uid);
    if (has_account(s, raw)) {
      *uid_out = uid;
      *slot_out = s;
      return 0;
    }
  }
  int ids[16];
  for (int i = 0; i < 16; i++) ids[i] = -1;
  if (sceUserServiceGetLoginUserIdList(ids) != 0) return -1;
  for (int i = 0; i < 16; i++) {
    if (ids[i] <= 0) continue;
    int s = slot_for(ids[i]);
    if (has_account(s, raw)) {
      *uid_out = ids[i];
      *slot_out = s;
      return 0;
    }
  }
  return -1;
}

static void b64(const uint8_t *in, size_t n, char *out) {
  static const char t[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  size_t i = 0, j = 0;
  while (i < n) {
    size_t rem = n - i;
    uint32_t v = (uint32_t)in[i] << 16 | (rem > 1 ? (uint32_t)in[i + 1] << 8 : 0) | (rem > 2 ? in[i + 2] : 0);
    out[j++] = t[(v >> 18) & 63];
    out[j++] = t[(v >> 12) & 63];
    out[j++] = rem > 1 ? t[(v >> 6) & 63] : '=';
    out[j++] = rem > 2 ? t[v & 63] : '=';
    i += 3;
  }
  out[j] = 0;
}

static void json_str(const char *s, char *out, size_t cap) {
  size_t j = 0;
  for (; *s && j + 7 < cap; s++) {
    unsigned char c = (unsigned char)*s;
    if (c == '"' || c == '\\') { out[j++] = '\\'; out[j++] = (char)c; }
    else if (c < 0x20) j += (size_t)snprintf(out + j, cap - j, "\\u%04x", c);
    else out[j++] = (char)c;
  }
  out[j] = 0;
}

static void reply(int fd, const char *line) {
  write(fd, line, strlen(line));
  write(fd, "\n", 1);
}

static void cmd_pair(int fd, unsigned long fw) {
  char out[512];
  if (!rp_init || !rp_gen_pin || !reg_get_int || !reg_set_int || !reg_get_bin) {
    snprintf(out, sizeof out, "{\"ok\":false,\"error\":\"missing on this firmware:%s%s%s%s%s\"}", rp_init ? "" : " sceRemoteplayInitialize",
             rp_gen_pin ? "" : " sceRemoteplayGeneratePinCode", reg_get_int ? "" : " sceRegMgrGetInt", reg_set_int ? "" : " sceRegMgrSetInt",
             reg_get_bin ? "" : " sceRegMgrGetBin");
    reply(fd, out);
    return;
  }
  int uid = -1, slot = -1;
  uint8_t raw[8];
  if (pick_user(&uid, &slot, raw) != 0) {
    reply(fd, "{\"ok\":false,\"error\":\"no signed-in user with an activated PSN account\"}");
    return;
  }
  /* Remote Play on: the service, and on FW 10.00+ this user (else pairing works and sessions fail). */
  reg_set_int(KEY_SERVICE_ENABLE, 1);
  if (fw >= 0x10000000ul) reg_set_int(key_user_enable((uint32_t)slot), 1);
  int rc = rp_init(0, 0);
  if (rc != 0 && rc != (int)0x80FC0003) {
    snprintf(out, sizeof out, "{\"ok\":false,\"error\":\"sceRemoteplayInitialize 0x%08X\"}", (unsigned)rc);
    reply(fd, out);
    return;
  }
  uint32_t pin = 0;
  rc = rp_gen_pin(&pin);
  if (rc != 0 && rp_pin_err) {
    /* A PIN from an earlier try is still live: cancel it and ask again. */
    rp_pin_err(1);
    usleep(500 * 1000);
    rc = rp_gen_pin(&pin);
  }
  if (rc != 0) {
    snprintf(out, sizeof out, "{\"ok\":false,\"error\":\"sceRemoteplayGeneratePinCode 0x%08X\"}", (unsigned)rc);
    reply(fd, out);
    return;
  }
  char acct[16], name[32] = "", name_esc[96];
  b64(raw, 8, acct);
  sceUserServiceGetUserName(uid, name, sizeof name);
  name[sizeof name - 1] = 0;
  json_str(name, name_esc, sizeof name_esc);
  snprintf(out, sizeof out, "{\"ok\":true,\"pin\":\"%08u\",\"account_id\":\"%s\",\"user\":\"%s\"}", (unsigned)pin, acct, name_esc);
  reply(fd, out);
}

static void cmd_status(int fd) {
  char out[160];
  uint32_t st = 0, err = 0;
  if (!rp_confirm) {
    reply(fd, "{\"ok\":false,\"error\":\"not available\"}");
    return;
  }
  int rc = rp_confirm(&st, &err);
  snprintf(out, sizeof out, "{\"ok\":%s,\"rc\":\"0x%08X\",\"status\":%u,\"err\":\"0x%08X\"}", rc == 0 ? "true" : "false", (unsigned)rc, (unsigned)st, (unsigned)err);
  reply(fd, out);
}

int main(void) {
  sceUserServiceInitialize(NULL);
  resolve();
  int srv = socket(AF_INET, SOCK_STREAM, 0);
  int one = 1;
  setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
  struct sockaddr_in a;
  memset(&a, 0, sizeof a);
  a.sin_family = AF_INET;
  a.sin_port = htons(PORT);
  a.sin_addr.s_addr = htonl(INADDR_ANY);
  if (bind(srv, (struct sockaddr *)&a, sizeof a) != 0 || listen(srv, 2) != 0) return 1;
  struct timeval tv = {5, 0};
  setsockopt(srv, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
  time_t end = time(NULL) + LIFETIME_S;
  int quit = 0;
  while (!quit && time(NULL) < end) {
    int fd = accept(srv, NULL, NULL);
    if (fd < 0) continue;
    struct timeval ctv = {30, 0};
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &ctv, sizeof ctv);
    char buf[128];
    size_t n = 0;
    for (;;) {
      ssize_t r = read(fd, buf + n, 1);
      if (r <= 0) break;
      if (buf[n] == '\n' || n + 2 >= sizeof buf) {
        buf[n] = 0;
        if (n && buf[n - 1] == '\r') buf[n - 1] = 0;
        if (strncmp(buf, "PAIR", 4) == 0) cmd_pair(fd, strtoul(buf + 4, NULL, 16));
        else if (strcmp(buf, "STATUS") == 0) cmd_status(fd);
        else if (strcmp(buf, "CANCEL") == 0) { if (rp_pin_err) rp_pin_err(1); reply(fd, "{\"ok\":true}"); }
        else if (strcmp(buf, "QUIT") == 0) { reply(fd, "{\"ok\":true}"); quit = 1; break; }
        else reply(fd, "{\"ok\":false,\"error\":\"unknown command\"}");
        n = 0;
        continue;
      }
      n++;
    }
    close(fd);
  }
  close(srv);
  return 0;
}
