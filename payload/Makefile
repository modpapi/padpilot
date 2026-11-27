# padpilot-pair.elf: the console-side pairing helper (build in WSL with the ps5-payload-sdk).
PS5_PAYLOAD_SDK ?= /opt/ps5-payload-sdk
include $(PS5_PAYLOAD_SDK)/toolchain/prospero.mk

ELF := padpilot-pair.elf
CFLAGS := -Wall -Werror -O2 -rdynamic

all: $(ELF)

$(ELF): padpilot-pair.c
	$(CC) $(CFLAGS) -o $@ $^ -lSceUserService -lSceRegMgr

clean:
	rm -f $(ELF)
