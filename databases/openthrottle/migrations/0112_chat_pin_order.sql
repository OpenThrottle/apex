-- The order of the pinned threads (plan 01a29439, decision 3).
--
-- `pin_order` is set exactly while a chat is pinned: ascending, so the smallest is first. Pinning
-- puts a chat before every other pinned one, unpinning clears it, and `chat.pinReorder` rewrites
-- it. A chat pinned before this column existed (an import) may keep NULL, which sorts after every
-- number.
ALTER TABLE chats ADD COLUMN pin_order INTEGER;

-- The order the pinned threads showed until now: newest activity first.
UPDATE chats
SET pin_order = (
    SELECT 1000 * COUNT(*)
    FROM chats other
    WHERE other.pinned = 1
      AND (other.updated_at > chats.updated_at
           OR (other.updated_at = chats.updated_at AND other.id > chats.id))
)
WHERE pinned = 1;
