#!/bin/sh
# Network lab (docs/TESTING.md, Network): builds real NAT topologies in Linux network namespaces
# and runs the ignored tests of apps/telegram-bot/tests/nat_lab.rs, one topology per test.
#
# Needs Linux, root, iproute2, iptables and ip6tables. Run from the repository root:
#   sudo scripts/lab/nat-lab.sh            # all tests
#   sudo scripts/lab/nat-lab.sh cgnat      # only the tests of one topology
#
# Namespaces: lab-wan (the internet: relay, and the bot unless it is behind NAT), lab-rtr (the
# device's home router), lab-cgn (the carrier NAT, topology cgnat only), lab-dev (the device),
# and lab-brt and lab-bot (the bot's own home router and the bot, topology both-nat).
# Addresses: 203.0.113.0/24, 198.51.100.0/24 and 2001:db8::/32 (documentation ranges) for the
# internet, 100.64.0.0/10 for the carrier network, 192.168.50.0/24 and 10.9.0.0/24 at home.
set -eu

ONLY=${1:-}
PORT=41641
NAMESPACES="lab-wan lab-rtr lab-cgn lab-dev lab-brt lab-bot"

teardown() {
    for ns in $NAMESPACES; do
        ip netns del "$ns" 2>/dev/null || true
    done
}
trap teardown EXIT INT TERM

in_ns() { ns=$1; shift; ip netns exec "$ns" "$@"; }

# link NS_A IF_A NS_B IF_B: a veth pair between two namespaces.
link() {
    ip link add "$2" netns "$1" type veth peer name "$4" netns "$3"
    in_ns "$1" ip link set "$2" up
    in_ns "$3" ip link set "$4" up
}

# nat NS OUT_IF MODE: a router that masquerades IPv4 out of OUT_IF and lets no new connection in.
# MODE symmetric maps each destination to a new random port; MODE cone keeps one mapping per
# inside address and port, as most home routers and carrier NATs do.
nat() {
    in_ns "$1" sysctl -qw net.ipv4.ip_forward=1
    if [ "$3" = symmetric ]; then
        in_ns "$1" iptables -t nat -A POSTROUTING -o "$2" -j MASQUERADE --random-fully
    else
        in_ns "$1" iptables -t nat -A POSTROUTING -o "$2" -j MASQUERADE
    fi
    in_ns "$1" iptables -P FORWARD DROP
    in_ns "$1" iptables -A FORWARD -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
    in_ns "$1" iptables -A FORWARD ! -i "$2" -j ACCEPT
}

# topology NAME: lab-wan <-> lab-rtr <-> lab-dev, or with lab-cgn between wan and rtr for cgnat.
topology() {
    teardown
    for ns in $NAMESPACES; do
        ip netns add "$ns"
        in_ns "$ns" ip link set lo up
    done

    if [ "$1" = cgnat ]; then
        link lab-wan w0 lab-cgn c0
        link lab-cgn c1 lab-rtr r0
        in_ns lab-wan ip addr add 203.0.113.1/24 dev w0
        in_ns lab-cgn ip addr add 203.0.113.2/24 dev c0
        in_ns lab-cgn ip addr add 100.64.0.1/10 dev c1
        in_ns lab-rtr ip addr add 100.64.0.2/10 dev r0
        in_ns lab-rtr ip route add default via 100.64.0.1
        nat lab-cgn c0 cone
    else
        link lab-wan w0 lab-rtr r0
        in_ns lab-wan ip addr add 203.0.113.1/24 dev w0
        in_ns lab-rtr ip addr add 203.0.113.2/24 dev r0
        in_ns lab-rtr ip route add default via 203.0.113.1
    fi

    link lab-rtr r1 lab-dev d0
    in_ns lab-rtr ip addr add 192.168.50.1/24 dev r1
    in_ns lab-dev ip addr add 192.168.50.2/24 dev d0
    in_ns lab-dev ip route add default via 192.168.50.1

    case $1 in
    symmetric) nat lab-rtr r0 symmetric ;;
    *) nat lab-rtr r0 cone ;;
    esac

    # The bot behind its own home router, on a second internet link of lab-wan.
    in_ns lab-wan sysctl -qw net.ipv4.ip_forward=1
    case $1 in
    both-nat)
        link lab-wan w1 lab-brt b0
        in_ns lab-wan ip addr add 198.51.100.1/24 dev w1
        in_ns lab-brt ip addr add 198.51.100.2/24 dev b0
        in_ns lab-brt ip route add default via 198.51.100.1
        link lab-brt b1 lab-bot o0
        in_ns lab-brt ip addr add 10.9.0.1/24 dev b1
        in_ns lab-bot ip addr add 10.9.0.2/24 dev o0
        in_ns lab-bot ip route add default via 10.9.0.1
        nat lab-brt b0 cone
        ;;
    esac

    if [ "$1" = udp-blocked ]; then
        in_ns lab-rtr iptables -I FORWARD -p udp -j DROP
    fi

    # IPv6 is routed without NAT, in every topology but cgnat. Only ipv6-open lets new
    # traffic in, and only UDP to the agent port.
    if [ "$1" != cgnat ] && [ "$IPV6" = yes ]; then
        for ns in lab-wan lab-rtr lab-dev; do
            in_ns "$ns" sysctl -qw net.ipv6.conf.all.accept_dad=0 net.ipv6.conf.default.accept_dad=0
        done
        in_ns lab-wan ip -6 addr add 2001:db8:1::1/64 dev w0 nodad
        in_ns lab-rtr ip -6 addr add 2001:db8:1::2/64 dev r0 nodad
        in_ns lab-rtr ip -6 addr add 2001:db8:2::1/64 dev r1 nodad
        in_ns lab-dev ip -6 addr add 2001:db8:2::2/64 dev d0 nodad
        in_ns lab-wan ip -6 route add 2001:db8:2::/64 via 2001:db8:1::2
        in_ns lab-rtr ip -6 route add default via 2001:db8:1::1
        in_ns lab-dev ip -6 route add default via 2001:db8:2::1
        in_ns lab-rtr sysctl -qw net.ipv6.conf.all.forwarding=1
        in_ns lab-rtr ip6tables -P FORWARD DROP
        in_ns lab-rtr ip6tables -A FORWARD -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
        in_ns lab-rtr ip6tables -A FORWARD ! -i r0 -j ACCEPT
        if [ "$1" = ipv6-open ]; then
            in_ns lab-rtr ip6tables -A FORWARD -i r0 -p udp --dport "$PORT" -j ACCEPT
        fi
        if [ "$1" = udp-blocked ]; then
            in_ns lab-rtr ip6tables -I FORWARD -p udp -j DROP
        fi
    fi
}

echo "Building the lab test..."
BIN=$(cargo test -p devicemesh-bot --test nat_lab --no-run 2>&1 |
    sed -n 's/.*Executable tests\/nat_lab\.rs (\(.*\))$/\1/p' | tail -n 1)
[ -x "$BIN" ] || { echo "nat_lab test binary not found" >&2; exit 1; }

# A kernel booted with ipv6.disable=1 has no /proc/sys/net/ipv6: skip the IPv6 parts then.
IPV6=no
[ -d /proc/sys/net/ipv6 ] && IPV6=yes

FAILED=0
run() {
    [ -z "$ONLY" ] || [ "$ONLY" = "$1" ] || return 0
    echo
    echo "== topology $1: $2"
    if [ "$1" = ipv6-open ] && [ "$IPV6" = no ]; then
        echo "== SKIP $2: this kernel has IPv6 turned off"
        return 0
    fi
    topology "$1"
    bot_ns=lab-wan
    [ "$1" = both-nat ] && bot_ns=lab-bot
    if in_ns "$bot_ns" "$BIN" --ignored --exact "$2" --nocapture; then
        echo "== PASS $2"
    else
        echo "== FAIL $2"
        FAILED=1
    fi
}

run symmetric symmetric_nat_without_relay_is_unreachable_with_a_reason
run symmetric symmetric_nat_with_relay_answers_and_names_the_path
run cgnat cgnat_without_relay_is_unreachable_with_a_reason
run cgnat cgnat_with_relay_answers_and_names_the_path
run ipv6-open public_ipv6_with_an_open_port_is_a_direct_path
run udp-blocked udp_blocked_goes_over_the_relay
run both-nat bot_and_device_behind_nat_answer_over_the_relay

exit "$FAILED"
