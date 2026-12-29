if not metadata_consistent() then return -2 end
local now = clock_ms()
cleanup_expired(now)
local deadline = tonumber(redis.call('ZSCORE', KEYS[1], ARGV[2]) or '0')
if deadline <= now then return 0 end
if redis.call('HGET', KEYS[2], ARGV[2]) ~= ARGV[3] .. '|' .. ARGV[4] then return 0 end
local ttl = tonumber(ARGV[1])
redis.call('ZADD', KEYS[1], now + ttl, ARGV[2])
preserve_ttl(ttl)
return 1
