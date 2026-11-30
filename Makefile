# Thin wrapper around Buildroot with the zerodeck external tree.
#
#   make                 configure (first run) and build output/images/sdcard.img
#   make menuconfig      any other target is passed through to Buildroot
#   make savedefconfig   write config changes back to configs/zerodeck_defconfig

O         ?= $(CURDIR)/output
DEFCONFIG ?= zerodeck_defconfig
BR_DIR    := $(CURDIR)/buildroot
BR_MAKE   := $(MAKE) -C $(BR_DIR) O=$(O) BR2_EXTERNAL=$(CURDIR)

.DEFAULT_GOAL := all

all: $(O)/.config
	$(BR_MAKE)

$(O)/.config: | $(BR_DIR)/Makefile
	$(BR_MAKE) $(DEFCONFIG)

defconfig: | $(BR_DIR)/Makefile
	$(BR_MAKE) $(DEFCONFIG)

$(BR_DIR)/Makefile:
	git submodule update --init buildroot

Makefile: ;

%: | $(BR_DIR)/Makefile
	$(BR_MAKE) $@

.PHONY: all defconfig
