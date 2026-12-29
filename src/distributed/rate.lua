if not metadata_consistent() then return {-2, 0} end
local now = clock_ms()
cleanup_expired(now)
local deadline = tonumber(redis.call('ZSCORE', KEYS[1], ARGV[1]) or '0')
if deadline <= now then return {-1, 0} end
if redis.call('HGET', KEYS[2], ARGV[1]) ~= ARGV[2] .. '|' .. ARGV[3] then return {-1, 0} end
local strictest = redis.call('ZRANGEBYSCORE', KEYS[5], '(0', '+inf', 'WITHSCORES', 'LIMIT', 0, 1)
if #strictest == 0 then return {0, tonumber(ARGV[4])} end
local rate = tonumber(strictest[2])
local capacity = math.max(1, math.min(65536, rate * 0.25))
local amount = math.min(tonumber(ARGV[4]), math.floor(capacity))
local last = tonumber(redis.call('HGET', KEYS[4], 'last') or now)
local tokens = tonumber(redis.call('HGET', KEYS[4], 'tokens') or capacity)
tokens = math.min(capacity, tokens + math.max(0, now - last) * rate / 1000)
local wait = 0
local granted = 0
if tokens >= amount then
    tokens = tokens - amount
    granted = amount
else
    -- No reservation on denial: another node can consume currently available
    -- credit. Retrying a successful but lost reply is forbidden by the caller.
    wait = math.min(1000, math.ceil((amount - tokens) * 1000 / rate))
end
redis.call('HSET', KEYS[4], 'tokens', tokens, 'last', now)
redis.call('PEXPIRE', KEYS[4], 60000)
return {wait, granted}
