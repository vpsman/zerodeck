# The desk stores the timezone (a POSIX TZ string) on the data partition.
if [ -r /data/zerodeck/TZ ]; then
	TZ=$(cat /data/zerodeck/TZ)
	export TZ
fi
