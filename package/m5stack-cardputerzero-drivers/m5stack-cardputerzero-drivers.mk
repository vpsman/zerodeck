################################################################################
#
# m5stack-cardputerzero-drivers
#
################################################################################

M5STACK_CARDPUTERZERO_DRIVERS_VERSION = a3fd3e83c0247e16e194e7e40f7fc1f5be933dd4
M5STACK_CARDPUTERZERO_DRIVERS_SITE = $(call github,m5stack,m5stack-linux-dtoverlays,$(M5STACK_CARDPUTERZERO_DRIVERS_VERSION))
M5STACK_CARDPUTERZERO_DRIVERS_LICENSE = GPL-2.0
M5STACK_CARDPUTERZERO_DRIVERS_LICENSE_FILES = COPYING
M5STACK_CARDPUTERZERO_DRIVERS_DEPENDENCIES = host-dtc
M5STACK_CARDPUTERZERO_DRIVERS_INSTALL_IMAGES = YES

M5STACK_CARDPUTERZERO_DRIVERS_MODULE_SUBDIRS = \
	modules/m5ioe1-1.0 \
	modules/tca8418-1.0 \
	modules/st7789v-1.0 \
	modules/es8389-1.0 \
	modules/bq27220-1.0 \
	modules/CardputerZero \
	modules/imu-1.0/bmi270 \
	modules/imu-1.0/magnetometer

# The IMU subdirectories use obj-$(CONFIG_...) lines.
M5STACK_CARDPUTERZERO_DRIVERS_MODULE_MAKE_OPTS = \
	CONFIG_BMI270=m CONFIG_BMI270_I2C=m \
	CONFIG_BMC150_MAGN=m CONFIG_BMC150_MAGN_BMI270=m

# Overlays used by the CardputerZero V0.5+ hardware (as in M5Stack's image).
M5STACK_CARDPUTERZERO_DRIVERS_OVERLAYS = \
	modules/CardputerZero/cardputerzero-v5-overlay \
	modules/bq27220-1.0/bq27220_v5 \
	modules/imu-1.0/bmi270_bmm150_overlay

define M5STACK_CARDPUTERZERO_DRIVERS_BUILD_OVERLAYS
	$(foreach o,$(M5STACK_CARDPUTERZERO_DRIVERS_OVERLAYS),
		$(HOSTCC) -E -nostdinc -undef -x assembler-with-cpp -P \
			-I $(LINUX_DIR)/include $(@D)/$(o).dts -o $(@D)/$(o).dts.pp
		$(HOST_DIR)/bin/dtc -@ -q -I dts -O dtb \
			-o $(@D)/$(o).dtbo $(@D)/$(o).dts.pp
	)
endef
M5STACK_CARDPUTERZERO_DRIVERS_POST_BUILD_HOOKS += M5STACK_CARDPUTERZERO_DRIVERS_BUILD_OVERLAYS

define M5STACK_CARDPUTERZERO_DRIVERS_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0644 "$(@D)/modules/st7789v-1.0/cardputerzero,st7789v_lcd.bin" \
		"$(TARGET_DIR)/lib/firmware/cardputerzero,st7789v_lcd.bin"
	$(INSTALL) -D -m 0644 $(@D)/modules/imu-1.0/bmi270-init-data.fw \
		$(TARGET_DIR)/lib/firmware/bmi270-init-data.fw
	$(INSTALL) -D -m 0644 $(@D)/modules/tca8418-1.0/tca8418_keypad_m5stack_keymap.map \
		$(TARGET_DIR)/usr/share/keymaps/tca8418_keypad_m5stack_keymap.map
	$(INSTALL) -D -m 0644 $(@D)/modules/tca8418-1.0/99-cardputer-zero-keyboard.rules \
		$(TARGET_DIR)/etc/udev/rules.d/99-cardputer-zero-keyboard.rules
	$(INSTALL) -D -m 0644 $(@D)/modules/st7789v-1.0/99-cardputer-zero-lcd.rules \
		$(TARGET_DIR)/etc/udev/rules.d/99-cardputer-zero-lcd.rules
endef

define M5STACK_CARDPUTERZERO_DRIVERS_INSTALL_IMAGES_CMDS
	$(foreach o,$(M5STACK_CARDPUTERZERO_DRIVERS_OVERLAYS),
		$(INSTALL) -D -m 0644 $(@D)/$(o).dtbo \
			$(BINARIES_DIR)/rpi-firmware/overlays/$(notdir $(o)).dtbo
	)
endef

$(eval $(kernel-module))
$(eval $(generic-package))
