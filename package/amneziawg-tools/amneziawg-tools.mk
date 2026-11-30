################################################################################
#
# amneziawg-tools: awg, for AmneziaWG and WireGuard interfaces
#
################################################################################

AMNEZIAWG_TOOLS_VERSION = 3.1.20260812
AMNEZIAWG_TOOLS_SITE = $(call github,amnezia-vpn,amneziawg-tools,v$(AMNEZIAWG_TOOLS_VERSION))
AMNEZIAWG_TOOLS_LICENSE = GPL-2.0
AMNEZIAWG_TOOLS_LICENSE_FILES = COPYING
AMNEZIAWG_TOOLS_MAKE_OPTS = WITH_BASHCOMPLETION=no WITH_WGQUICK=no WITH_SYSTEMDUNITS=no

define AMNEZIAWG_TOOLS_BUILD_CMDS
	$(TARGET_MAKE_ENV) $(TARGET_CONFIGURE_OPTS) $(MAKE) $(AMNEZIAWG_TOOLS_MAKE_OPTS) \
		-C $(@D)/src
endef

define AMNEZIAWG_TOOLS_INSTALL_TARGET_CMDS
	$(TARGET_MAKE_ENV) $(TARGET_CONFIGURE_OPTS) $(MAKE) $(AMNEZIAWG_TOOLS_MAKE_OPTS) \
		-C $(@D)/src install DESTDIR=$(TARGET_DIR)
endef

$(eval $(generic-package))
