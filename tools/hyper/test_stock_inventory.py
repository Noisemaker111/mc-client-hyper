import unittest

from stock_inventory import check_inventory


class StockInventory(unittest.TestCase):
    prefix = "[Server thread/INFO]: HorizonProbe has the following entity data: "

    def test_counts_belong_to_their_items(self):
        expected = {"minecraft:sugar": 6, "minecraft:glass_bottle": 2}
        rows = '[{Slot: 0b, count: 6, id: "minecraft:sugar"}, {id: "minecraft:glass_bottle", Slot: 1b, count: 2}]'
        check_inventory(self.prefix + rows, expected)
        for bad in (rows.replace("6,", "2,").replace("2}", "6}"), rows.replace("1b", "0b"),
                    rows.replace("6,", "60,"), rows[:-1], rows.replace("6,", "6, count: 1,")):
            with self.assertRaises(RuntimeError):
                check_inventory(self.prefix + bad, expected)

    def test_exact_slot_and_omitted_single_count(self):
        row = '[{id: "probe:switch", Slot: 0b}]'
        check_inventory(self.prefix + row, {"probe:switch": 1}, slot_zero=("probe:switch", 1))
        with self.assertRaises(RuntimeError):
            check_inventory(self.prefix + row.replace("0b", "1b"), {"probe:switch": 1}, slot_zero=("probe:switch", 1))

    def test_inventory_belongs_to_the_requested_player(self):
        line = self.prefix.replace("HorizonProbe", "HorizonObserver") + '[{count: 2, Slot: 0b, id: "minecraft:torch"}]'
        check_inventory(line, {"minecraft:torch": 2}, player="HorizonObserver")
        with self.assertRaises(RuntimeError):
            check_inventory(line, {"minecraft:torch": 2})
        with self.assertRaises(RuntimeError):
            check_inventory(line.replace("HorizonObserver", "OtherHorizonObserver"),
                            {"minecraft:torch": 2}, player="HorizonObserver")
