# rs-termix server stats. Fed to /bin/sh -s on stdin. It only reads.
# A section counts only when the next marker follows it.
LC_ALL=C
export LC_ALL
PATH=$PATH:/usr/sbin:/sbin
echo 'rs-termix-stats 1'
case $(uname -s) in
Linux)
    echo @cpu
    head -n 1 /proc/stat
    sleep 0.5 2>/dev/null || sleep 1
    head -n 1 /proc/stat
    echo @mem
    grep -E '^(MemTotal|MemAvailable|MemFree|Buffers|Cached|SwapTotal|SwapFree):' /proc/meminfo
    echo @load
    cat /proc/loadavg
    echo @uptime
    cat /proc/uptime
    echo @cores
    grep -c '^cpu[0-9]' /proc/stat
    echo @os
    head -c 4096 /etc/os-release 2>/dev/null | grep -E '^PRETTY_NAME='
    echo @net
    head -n 200 /proc/net/dev | tail -n +3
    ;;
Darwin | FreeBSD | OpenBSD)
    echo @mem
    sysctl -n hw.memsize 2>/dev/null || sysctl -n hw.physmem
    echo @load
    sysctl -n vm.loadavg
    echo @uptime
    sysctl -n kern.boottime
    date +%s
    echo @cores
    sysctl -n hw.ncpu
    echo @os
    uname -sr
    ;;
*)
    echo @unavailable
    ;;
esac
echo @disk
df -kP / 2>/dev/null | tail -n 1
echo @end
