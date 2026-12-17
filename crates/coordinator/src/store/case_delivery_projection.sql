CREATE INDEX IF NOT EXISTS case_delivery_by_origin ON master_case_delivery_intents(origin_receipt_id);
CREATE INDEX IF NOT EXISTS bot_command_by_message ON master_bot_command_receipts(message_id);
CREATE VIEW case_delivery_unregistered AS
 SELECT i.delivery_key,b.message_id,CASE WHEN b.destination_digest IS NULL THEN 'destination_unavailable'
   ELSE 'destination_not_registered' END AS reason
 FROM master_case_delivery_intents i JOIN master_bot_command_receipts b ON b.receipt_id=i.origin_receipt_id
 WHERE NOT EXISTS(SELECT 1 FROM master_case_reply_destinations d WHERE d.receipt_id=b.receipt_id)
 AND NOT EXISTS(SELECT 1 FROM master_case_delivery_attempts a WHERE a.delivery_key=i.delivery_key);
