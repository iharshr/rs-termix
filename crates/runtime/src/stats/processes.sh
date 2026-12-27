# rs-termix process list. Fed to /bin/sh -s on stdin. It only reads, and only
# the short kernel name of a process: never its arguments or environment.
LC_ALL=C
export LC_ALL
PATH=$PATH:/usr/sbin:/sbin
echo 'rs-termix-processes 1'
case $(uname -s) in
Linux)
    # Each reading is cut so that both fit under the 1 MiB output limit. The
    # empty line ends a record that was cut.
    r() {
        echo @cpu
        head -n 1 /proc/stat
        echo @procs
        cat /proc/[0-9]*/stat 2>/dev/null | head -c 500000
        echo
    }
    echo @linux
    echo @mem
    grep '^MemTotal:' /proc/meminfo
    echo @page
    getconf PAGESIZE 2>/dev/null || grep -m 1 '^KernelPageSize:' /proc/self/smaps
    r
    sleep 1
    r
    ;;
Darwin | FreeBSD | OpenBSD)
    echo @bsd
    echo @cores
    sysctl -n hw.ncpu
    echo @ps
    ps -axo pid=,pcpu=,pmem=,ucomm= 2>/dev/null | head -c 500000
    echo
    ;;
*)
    echo @unavailable
    ;;
esac
echo @end
