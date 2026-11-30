################################################################################
#
# amneziawg-module: the AmneziaWG kernel module (WireGuard + obfuscation)
#
################################################################################

AMNEZIAWG_MODULE_VERSION = 3.1.20261113-02
AMNEZIAWG_MODULE_SITE = $(call github,amnezia-vpn,amneziawg-linux-kernel-module,v$(AMNEZIAWG_MODULE_VERSION))
AMNEZIAWG_MODULE_LICENSE = GPL-2.0
AMNEZIAWG_MODULE_LICENSE_FILES = COPYING
# It carries its own WireGuard sources; only kernel headers are needed.
AMNEZIAWG_MODULE_MODULE_SUBDIRS = src

# The crypto and tunnel helpers it links against (in-tree WireGuard's deps).
define AMNEZIAWG_MODULE_LINUX_CONFIG_FIXUPS
	$(call KCONFIG_ENABLE_OPT,CONFIG_NET_UDP_TUNNEL)
	$(call KCONFIG_SET_OPT,CONFIG_WIREGUARD,m)
endef

$(eval $(kernel-module))
$(eval $(generic-package))
