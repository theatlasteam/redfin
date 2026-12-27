#!/bin/sh
# BusyBox udhcpc only negotiates leases. Apply the lease to Wi-Fi alone.
set -eu
case "$interface" in wlan[0-9]*|wlp*) ;; *) exit 1;; esac
case "$1" in
  deconfig) busybox ip -4 addr flush dev "$interface";;
  bound|renew)
    busybox ifconfig "$interface" "$ip" netmask "${subnet:-255.255.255.0}" up
    for gw in ${router:-}; do
      busybox ip route replace default via "$gw" dev "$interface" metric 100
      break
    done
    if [ -n "${dns:-}" ]; then
      file=/run/redfin/wifi-resolv.conf
      mkdir -p /run/redfin
      if [ ! -f "$file" ]; then
        busybox cp /etc/resolv.conf "$file"
        busybox mount --bind "$file" /etc/resolv.conf
      fi
      for ns in $dns; do printf 'nameserver %s\n' "$ns"; done >"$file"
    fi;;
esac
